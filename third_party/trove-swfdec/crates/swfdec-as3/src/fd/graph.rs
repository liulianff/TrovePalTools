//! Port of `Graph.printGraph` (Graph.java orig 4065–5049) and `handleLoop`
//! (orig 5082–5331) plus their small helpers, over the shared `It` item
//! model (the K enum already carries every graph-stage composite).
//!
//! First-cut scope, verified against the 26.5.0 sources:
//! * direct `lookupswitch` fan-out synthesis and the literal/local-register
//!   strict-equality selector fold are ported; broader `AVM2Graph.check`
//!   chain discovery remains incomplete
//! * catch-all and switch-based finally handlers are distinguished using
//!   a private, offset-preserving view of the dispatch edges
//! * the two-pass graph rebuild and second-pass loop detection are mirrored
//!   by the driver below
//! * per-part translation mirrors `AVM2GraphSource.translatePart`:
//!   `processJumps=false`, fresh visited array, range [part.start, part.end]
//! * `currentRet.addAll(output)` on the normal path (Graph.java orig 4469)

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use swfdec_abc::model::{trait_kind, Abc, Trait, TraitData};

use super::item::{self, BinOp, It, K};
use super::loops::{leads_to, LoopData, ThrowState};
use super::names::Names;
use super::part::{part_key, PKey, PartGraph};
use super::stack::{Output, Stack};
use super::translate::{to_source_output, Ctx};

#[path = "finally.rs"]
mod finally;
#[path = "xml_filter.rs"]
mod xml_filter;
#[path = "stack_spill.rs"]
mod stack_spill;
use finally::Handler;

/// `StopPartKind` (Graph.java).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopPartKind {
    Other,
    BlockClose,
}

/// Shared per-body state for a print run.
pub struct GraphEnv<'a> {
    pub g: &'a PartGraph,
    pub insns: &'a [crate::insn::Insn],
    pub ctx: &'a mut super::translate::Ctx<'a>,
    pub found_gotos: Vec<It>,
    pub has_empty_stack_pops: bool,
    pub gotos_used: bool,
    pub part_codes: HashMap<PKey, Output>,
    pub part_code_pos: HashMap<PKey, usize>,
    /// `SecondPassData.switchCases` / `switchBreaks` shared with loop detection.
    pub switch_cases: Vec<Vec<PKey>>,
    pub switch_breaks: Vec<PKey>,
    /// `Graph.doNotProcessIfs`, true during the first graph pass.
    pub do_not_process_ifs: bool,
    /// Exception indices already consumed by `checkTry` in this pass.
    pub parsed_exceptions: HashSet<usize>,
    handlers: Vec<Handler>,
    entering_try: Option<PKey>,
}

/// `LoopLocalData` (Graph.java orig 5051).
struct LoopFrame {
    loop_item: It,
    current_loop: usize,
    /// The list containing the loop item (`ret` in Java) — replacements
    /// happen here.
    parent_list: Output,
    /// `loopItem.commands` — the body walk target.
    body: Output,
    /// Stack snapshot before entering the loop; FFDec reuses it for the exit.
    pre_loop_stack: Stack,
    loop_type_found: bool,
    do_while_candidate: bool,
    precontinue_commands: Vec<It>,
}

/// `printGraph` (orig 4093). Appends composed commands into `ret`
/// (`currentRet` in Java).
#[allow(clippy::too_many_arguments)]
pub fn print_graph(
    env: &mut GraphEnv,
    visited: &mut HashSet<PKey>,
    stack: &mut Stack,
    all_parts: &[PKey],
    parent: Option<PKey>,
    part: Option<PKey>,
    stop_part: Vec<PKey>,
    stop_part_kind: Vec<StopPartKind>,
    loops: &mut Vec<LoopData>,
    throw_states: &mut [ThrowState],
    ret: &Output,
    path: &str,
    recursion_level: usize,
) -> Result<(), String> {
    let mut parent = parent;
    // `cur` is Java's currentRet: the list the walk appends into; it
    // rebinds to the loop body when a loop is entered.
    let mut cur: Output = Rc::clone(ret);
    let mut loop_stack: Vec<LoopFrame> = Vec::new();
    let mut next_one_part: Option<PKey> = None;
    let mut is_loop = false;
    let mut current_loop: Option<usize> = None;
    let mut loop_type_found = false;
    let mut do_while_candidate = false;
    let mut precontinue_commands: Vec<It> = Vec::new();
    let mut stop_part = stop_part;
    let mut stop_part_kind = stop_part_kind;
    let mut walk_part: Option<PKey> = part;
    let mut last_translated_part: Option<PKey> = None;
    let mut expression_stack_join: Option<PKey> = None;
    let mut linear_output_start = 0usize;

    'loop_print_graph: loop {
        if recursion_level > all_parts.len() + 1 {
            return Err("printGraph max recursion level reached.".to_string());
        }
        let Some(part) = walk_part else {
            break 'loop_print_graph;
        };
        // (checkPartWithOutput: identity without finally bookkeeping)
        let v_can_handle_loop = can_handle_loop(env, loops, part);
        for (li, el) in loops.iter().enumerate() {
            if el.continue_part == Some(part) && el.phase == 0 {
                if v_can_handle_loop {
                    current_loop = Some(li);
                    loops[li].phase = 1;
                    is_loop = true;
                }
                break;
            }
        }
        if is_loop {
            // makeAllCommands(ret, stack) + UniversalLoopItem
            let pre_loop_stack = stack.clone_stack();
            stack.finish_block(&cur, true);
            let li = item::mk(
                K::UniversalLoop {
                    loop_id: loops[current_loop.unwrap()].id as i32,
                    expression: Vec::new(),
                    commands: Vec::new(),
                },
                None,
                None,
                item::prec::PRIMARY,
                None,
            );
            // FFDec adds the loop item to `currentRet`, which can differ from
            // the original `ret` after entering a nested branch or loop.
            cur.borrow_mut().push(Rc::clone(&li));
            let cl = current_loop.unwrap();
            if let Some(pre) = loops[cl].pre_continue {
                let backup = pre;
                loops[cl].pre_continue = None;
                let mut stop_part2 = stop_part.clone();
                stop_part2.push(loops[cl].continue_part.unwrap_or((-1, -1)));
                let mut stop_part_kind2 = stop_part_kind.clone();
                stop_part_kind2.push(StopPartKind::Other);
                let mut sub_visited: HashSet<PKey> = HashSet::new();
                let loop_phases: Vec<i32> = loops.iter().map(|l| l.phase).collect();
                let throw_states_backup: Vec<i32> = throw_states.iter().map(|t| t.state).collect();
                let pre_ret: Output = Rc::new(RefCell::new(Vec::new()));
                print_graph(
                    env,
                    &mut sub_visited,
                    &mut Stack::new(env.ctx.max_temp.clone()),
                    all_parts,
                    None,
                    Some(backup),
                    stop_part2,
                    stop_part_kind2,
                    loops,
                    throw_states,
                    &pre_ret,
                    path,
                    recursion_level + 1,
                )?;
                loops[cl].pre_continue = Some(backup);
                precontinue_commands = pre_ret.borrow().clone();
                check_continue_at_the_end(&mut precontinue_commands, loops[cl].id);
                if let Some(last) = precontinue_commands.last() {
                    if let K::If {
                        on_true, on_false, ..
                    } = &last.borrow().k
                    {
                        let t_break = on_true.len() == 1
                            && matches!(&on_true[0].borrow().k, K::Break { loop_id, .. } if *loop_id == loops[cl].id as i64);
                        let f_cont = on_false.len() == 1
                            && matches!(&on_false[0].borrow().k, K::Continue { loop_id, .. } if *loop_id == loops[cl].id as i64);
                        let t_cont = on_true.len() == 1
                            && matches!(&on_true[0].borrow().k, K::Continue { loop_id, .. } if *loop_id == loops[cl].id as i64);
                        let f_break = on_false.len() == 1
                            && matches!(&on_false[0].borrow().k, K::Break { loop_id, .. } if *loop_id == loops[cl].id as i64);
                        if (t_break && f_cont) || (t_cont && f_break) {
                            do_while_candidate = true;
                        }
                    }
                }
                if !do_while_candidate {
                    for it in &precontinue_commands {
                        if matches!(&it.borrow().k, K::Block { .. }) {
                            loops[cl].pre_continue = None;
                            break;
                        }
                    }
                    if loops[cl].pre_continue.is_none() {
                        precontinue_commands.clear();
                        for (i, ph) in loop_phases.iter().enumerate() {
                            loops[i].phase = *ph;
                        }
                        for (i, st) in throw_states_backup.iter().enumerate() {
                            throw_states[i].state = *st;
                        }
                    }
                }
            }
            let body: Output = Rc::new(RefCell::new(Vec::new()));
            loop_stack.push(LoopFrame {
                loop_item: Rc::clone(&li),
                current_loop: cl,
                parent_list: Rc::clone(&cur),
                body: Rc::clone(&body),
                pre_loop_stack,
                loop_type_found,
                do_while_candidate,
                precontinue_commands: precontinue_commands.clone(),
            });
            // the body walk targets the loop's command list
            cur = Rc::clone(&body);
        }
        // loop closures: break / precontinue / continue
        // The exit of an inner loop can also be the outer loop's increment
        // block. Classify the edge in the innermost active loop first, then
        // the enclosing walk will handle the continuation of its own loop.
        // A try can start exactly at the active loop header. Its first
        // protected instruction is not a back edge into that loop.
        let entering_try = env.entering_try.take() == Some(part);
        let closing_loop = loops
            .iter()
            .enumerate()
            .rev()
            .filter(|(index, loop_)| {
                loop_.phase == 1
                    && current_loop != Some(*index)
                    && !(entering_try && loop_.continue_part == Some(part))
                    && [loop_.break_part, loop_.pre_continue, loop_.continue_part]
                        .contains(&Some(part))
            })
            .max_by_key(|(_, loop_)| {
                let mut parent = loop_.parent_loop;
                let mut depth = 0;
                while let Some(index) = parent {
                    if depth == loops.len() {
                        break;
                    }
                    depth += 1;
                    parent = loops[index].parent_loop;
                }
                depth
            });
        if let Some((_, el)) = closing_loop {
            // FFDec skips `currentLoop` here. The loop header is also its
            // continue part, so handling it as a closure in the same pass
            // would emit an immediate continue before translating the header.
            let hit = if el.break_part == Some(part) {
                let is_script_end = part.0 as usize >= env.insns.len().saturating_sub(1);
                Some(item::mk(
                    K::Break {
                        loop_id: el.id as i64,
                        is_script_end,
                    },
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                ))
            } else if el.pre_continue == Some(part) || el.continue_part == Some(part) {
                Some(item::mk(
                    K::Continue {
                        loop_id: el.id as i64,
                    },
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                ))
            } else {
                None
            };
            if let Some(item_) = hit {
                if let Some(cl) = current_loop {
                    loops[cl].phase = 0;
                }
                stack.finish_block(&cur, true);
                cur.borrow_mut().push(item_);
                break 'loop_print_graph;
            }
        }
        // stop parts
        if stop_part.contains(&part) {
            let mut is_real_stop_part = false;
            for i in (0..stop_part_kind.len()).rev() {
                if stop_part_kind[i] == StopPartKind::Other && stop_part[i] == part {
                    is_real_stop_part = true;
                    break;
                }
                if stop_part_kind[i] == StopPartKind::BlockClose {
                    if stop_part[i] == part {
                        is_real_stop_part = true;
                    }
                    break;
                }
            }
            if is_real_stop_part {
                if let Some(cl) = current_loop {
                    loops[cl].phase = 0;
                }
                break 'loop_print_graph;
            }
        }
        stack.set_connected_output(cur.borrow().len(), Rc::clone(&cur));
        // code end → ScriptEndItem
        if (env.insns.len() as i64) <= part.0 {
            let last_is_exit = cur.borrow().last().is_some_and(|i| {
                matches!(
                    &i.borrow().k,
                    K::ScriptEnd | K::ReturnValue | K::ReturnVoid | K::Throw
                )
            });
            if !last_is_exit {
                stack.set_connected_output(0, Rc::clone(&cur));
                stack.add_to_output(item::mk(
                    K::ScriptEnd,
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                ));
            }
            break 'loop_print_graph;
        }
        // AVM2Graph.canHandleVisited: an unparsed try start must be allowed
        // through once so check_try can claim it before a recursive try walk.
        let can_handle_visited = can_handle_visited(env, part);
        // visited → goto fallback
        let replay = can_handle_visited && visited.contains(&part)
            && stack.is_empty() && replayable_tail(env, part, loops);
        if can_handle_visited && visited.contains(&part) && !replay {
            let label_name = format!("addr{}", env.insns[part.0 as usize].offset);
            if let Some(first_code) = env.part_codes.get(&part) {
                let mut fc = first_code.borrow_mut();
                let mut label_pos = env.part_code_pos.get(&part).copied().unwrap_or(fc.len());
                label_pos = label_pos.min(fc.len());
                let existing_label = fc
                    .get(label_pos)
                    .is_some_and(|i| matches!(&i.borrow().k, K::Label { .. }));
                if !existing_label {
                    fc.insert(
                        label_pos,
                        item::mk(
                            K::Label {
                                label_name: label_name.clone(),
                            },
                            None,
                            None,
                            item::prec::PRIMARY,
                            None,
                        ),
                    );
                }
            }
            let gi = item::mk(
                K::Goto {
                    label_name: Some(label_name),
                    target_commands: Vec::new(),
                },
                None,
                None,
                item::prec::PRIMARY,
                None,
            );
            ret.borrow_mut().push(gi);
            env.gotos_used = true;
            break 'loop_print_graph;
        }
        if can_handle_visited {
            visited.insert(part);
        }
        // Keep the output range from which a later instruction may recover a
        // PushItem. A folded expression join continues the same range so a
        // value saved before its branches remains available after the join.
        let continues_expression = !is_loop && expression_stack_join == Some(part);
        if !continues_expression
            && (is_loop
                || parent.is_none()
                || parent != last_translated_part
                || !is_single_linear_transition(env.g, parent.expect("checked above"), part))
        {
            linear_output_start = cur.borrow().len();
        }
        last_translated_part = None;
        expression_stack_join = None;
        // DECOMPILING PART — translate the part into `output`
        if let Some(try_result) = check_try(
            env,
            visited,
            stack,
            all_parts,
            loops,
            throw_states,
            part,
            &stop_part,
            &stop_part_kind,
            path,
            recursion_level,
        )? {
            cur.borrow_mut().push(try_result.item);
            cur.borrow_mut().extend(try_result.trailing_commands);
            if let Some(after_part) = try_result.after_part {
                parent = Some(part);
                walk_part = Some(after_part);
                is_loop = false;
                current_loop = None;
                loop_type_found = false;
                do_while_candidate = false;
                precontinue_commands.clear();
                continue 'loop_print_graph;
            }
            break 'loop_print_graph;
        }
        let output: Output = Rc::new(RefCell::new(Vec::new()));
        if can_handle_visited && !replay {
            env.part_codes.insert(part, Rc::clone(&cur));
            env.part_code_pos.insert(part, cur.borrow().len());
        }
        stack.set_connected_output(cur.borrow().len(), Rc::clone(&output));
        stack.set_preceding_output(Some(Rc::clone(&cur)), linear_output_start);
        {
            let mut part_visited = vec![false; env.insns.len()];
            let start = part.0 as usize;
            let end = part.1 as usize;
            if end < env.insns.len() {
                let ctx = &mut *env.ctx;
                let translated = to_source_output(
                    ctx,
                    stack,
                    &output,
                    env.insns,
                    start,
                    end,
                    &mut part_visited,
                );
                stack.set_preceding_output(None, 0);
                translated?;
            }
        }
        stack.set_preceding_output(None, 0);
        if stack_is_empty_and_has_pops(stack) {
            env.has_empty_stack_pops = true;
        }
        // check(...) = null on the no-switch path
        cur.borrow_mut().extend(output.borrow().iter().cloned());
        last_translated_part = Some(part);
        stack.set_connected_output(cur.borrow().len(), Rc::clone(&cur));
        // branch composition
        let nps = next_parts(env.g, part);
        let strict_switch = if nps.len() == 2 && stack.len() == 1 {
            strict_switch_chain(env, stack, &cur, part, visited, &stop_part)?
        } else {
            None
        };
        if let Some((selector, values, targets, predicates)) = strict_switch {
            stack.pop();
            visited.extend(predicates);
            let (switch_item, next) = make_lookup_switch(
                env, visited, stack, &cur, all_parts, loops, throw_states, part,
                &targets, &stop_part, &stop_part_kind, selector, Some(values), path, recursion_level,
            )?;
            cur.borrow_mut().push(switch_item);
            next_one_part = next;
        } else if nps.len() > 2 {
            let Some(insn) = env.insns.get(part.1 as usize) else {
                return Err(format!("switch part {:?} has no source instruction", part));
            };
            if insn.name != "lookupswitch" {
                return Err(format!(
                    "printGraph: non-lookupswitch fan-out {} at part {:?} is unsupported",
                    nps.len(),
                    part
                ));
            }
            let switched_object = stack.pop();
            stack.finish_block(&cur, true);
            let (switch_item, next) = make_lookup_switch(
                env,
                visited,
                stack,
                &cur,
                all_parts,
                loops,
                throw_states,
                part,
                &nps,
                &stop_part,
                &stop_part_kind,
                switched_object,
                None,
                path,
                recursion_level,
            )?;
            cur.borrow_mut().push(switch_item);
            next_one_part = next;
        } else if nps.len() == 2 {
            let mut expr = stack.pop();
            let nps0 = nps[0];
            let mut nps1 = nps[1];
            // A jumps to C, otherwise B tests whether to skip C and join
            // at D. C is reachable from both edges but does not postdominate
            // B. Merge the two predicates before visiting C, so its body is
            // executed exactly once whenever A || !B holds.
            if stack.is_empty() && env.ctx.body.exceptions.is_empty()
                && nps1.0 == part.1 + 1 && nps1.1 + 1 == nps0.0
                && nps1.1 >= nps1.0 && nps1.1 < env.insns.len() as i64
                && !visited.contains(&nps1) && !stop_part.contains(&nps1)
                && env.g.parts[env.g.index_of(nps1)].refs.len() == 1
            {
                let rhs = &env.insns[nps1.0 as usize..=nps1.1 as usize];
                let edges = next_parts(env.g, nps1);
                if let [join, shared] = edges.as_slice() {
                    if *shared == nps0 && join.0 > nps0.1
                        && simple_predicate(rhs)
                        && shared_predicate_exit(env.g, env.insns, nps0, *join)
                    {
                        let mut test_stack = stack.clone_stack();
                        let output: Output = Rc::new(RefCell::new(Vec::new()));
                        test_stack.set_connected_output(0, Rc::clone(&output));
                        to_source_output(env.ctx, &mut test_stack, &output, env.insns,
                            nps1.0 as usize, nps1.1 as usize, &mut vec![false; env.insns.len()])?;
                        if output.borrow().is_empty() && test_stack.len() == 1 {
                            let second = invert_item(&test_stack.pop());
                            expr = logical_binop(BinOp::Or, expr, second, part.1 as usize);
                            visited.insert(nps1);
                            nps1 = *join;
                        }
                    }
                }
            }
            let is_empty = nps0 == nps1;
            let mut next =
                get_common_part(env.g, &[nps0, nps1], loops, throw_states, env.insns.len());
            let mut stop_part2 = stop_part.clone();
            let mut stop_part_kind2 = stop_part_kind.clone();
            if !is_empty {
                if let Some(nx) = next {
                    stop_part2.push(nx);
                    stop_part_kind2.push(StopPartKind::BlockClose);
                }
            }
            let mut has_on_true = Some(nps1) != next;
            let mut has_on_false = Some(nps0) != next;
            if nps1.0 >= env.insns.len() as i64 || nps0.0 >= env.insns.len() as i64 {
                next = None;
                has_on_true = true;
                has_on_false = true;
            }
            if is_empty {
                next = Some(nps0);
            }
            let mut on_true: Vec<It> = Vec::new();
            if !is_empty && has_on_true {
                let mut true_stack = stack.clone_stack();
                let on_true_rc: Output = Rc::new(RefCell::new(Vec::new()));
                print_graph(
                    env,
                    visited,
                    &mut true_stack,
                    all_parts,
                    Some(part),
                    Some(nps1),
                    stop_part2.clone(),
                    stop_part_kind2.clone(),
                    loops,
                    throw_states,
                    &on_true_rc,
                    path,
                    recursion_level + 1,
                )?;
                make_all_branch_commands(&on_true_rc, &mut true_stack);
                on_true = on_true_rc.borrow().clone();
            }
            let mut on_false: Vec<It> = Vec::new();
            if !is_empty && has_on_false {
                let mut false_stack = stack.clone_stack();
                let on_false_rc: Output = Rc::new(RefCell::new(Vec::new()));
                print_graph(
                    env,
                    visited,
                    &mut false_stack,
                    all_parts,
                    Some(part),
                    Some(nps0),
                    stop_part2.clone(),
                    stop_part_kind2.clone(),
                    loops,
                    throw_states,
                    &on_false_rc,
                    path,
                    recursion_level + 1,
                )?;
                make_all_branch_commands(&on_false_rc, &mut false_stack);
                on_false = on_false_rc.borrow().clone();
            }
            let mut add_after_if: Option<It> = None;
            if let (Some(lt), Some(lf)) = (on_true.last(), on_false.last()) {
                let pair = match (&lt.borrow().k, &lf.borrow().k) {
                    (K::Continue { loop_id: a }, K::Continue { loop_id: b }) if a == b => true,
                    _ => false,
                };
                if pair {
                    add_after_if = on_true.pop();
                    on_false.pop();
                }
            }
            let mut ternar_candidate = !is_empty_items(&on_true)
                && !is_empty_items(&on_false)
                && on_true
                    .last()
                    .is_some_and(|i| matches!(&i.borrow().k, K::Push { .. }))
                && on_false
                    .last()
                    .is_some_and(|i| matches!(&i.borrow().k, K::Push { .. }))
                && can_be_commaised(&on_true)
                && can_be_commaised(&on_false);
            if ternar_candidate {
                remove_shared_stack_prefix_from_branches(&mut on_true, &mut on_false, stack);
                ternar_candidate = !is_empty_items(&on_true)
                    && !is_empty_items(&on_false)
                    && on_true
                        .last()
                        .is_some_and(|item| matches!(&item.borrow().k, K::Push { .. }))
                    && on_false
                        .last()
                        .is_some_and(|item| matches!(&item.borrow().k, K::Push { .. }))
                    && can_be_commaised(&on_true)
                    && can_be_commaised(&on_false);
            }
            if ternar_candidate {
                let ternar_on_true = comma_or_value(&on_true);
                let ternar_on_false = comma_or_value(&on_false);
                let top = item::mk(
                    K::Ternary {
                        expression: invert_item(&expr),
                        on_true: ternar_on_true,
                        on_false: ternar_on_false,
                    },
                    None,
                    None,
                    item::prec::CONDITIONAL,
                    None,
                );
                if let Some(join) = next {
                    let join_part = &env.g.parts[env.g.index_of(join)];
                    if join_part.refs.len() == 2
                        && on_true.len() == 1
                        && on_false.len() == 1
                        && !contains_stack_operations(&top)
                    {
                        expression_stack_join = Some(join);
                    }
                }
                stack.push(top);
            } else {
                let mut expr = expr;
                let mut on_true = on_true;
                let mut on_false = on_false;
                if on_true.is_empty() && !on_false.is_empty() {
                    expr = invert_item(&expr);
                    std::mem::swap(&mut on_true, &mut on_false);
                }
                // A call in the second operand can save its receiver before
                // pushing the result. Fold that alias while the store and
                // the pushed expression are still in the same branch.
                if let [pop, assignment, push] = on_true.as_slice() {
                    if matches!(pop.borrow().k, K::Pop { .. })
                        && matches!(assignment.borrow().k, K::SetLocal { .. })
                        && matches!(push.borrow().k, K::Push { .. })
                    {
                        fold_dynamic_call_receivers(&mut on_true, env.insns);
                    }
                }
                let short_circuit =
                    compose_short_circuit(&expr, &on_true, &on_false, stack, &cur, part.1 as usize);
                if !short_circuit && (!on_true.is_empty() || !on_false.is_empty()) {
                    let if_item = item::mk(
                        K::If {
                            expression: invert_item(&expr),
                            on_true,
                            on_false,
                            decision_part: part.0 as i32,
                            on_true_part: nps0.0 as i32,
                            on_false_part: nps1.0 as i32,
                        },
                        None,
                        None,
                        item::prec::PRIMARY,
                        None,
                    );
                    cur.borrow_mut().push(if_item);
                }
            }
            if let Some(aai) = add_after_if {
                cur.borrow_mut().push(aai);
            }
            next_one_part = next;
        } else if nps.len() == 1 {
            next_one_part = Some(nps[0]);
        } else {
            stack.finish_block(&cur, true);
        }
        if let Some(nx) = next_one_part {
            parent = Some(part);
            walk_part = Some(nx);
            let _ = parent;
            next_one_part = None;
            is_loop = false;
            current_loop = None;
            loop_type_found = false;
            do_while_candidate = false;
            precontinue_commands.clear();
            continue 'loop_print_graph;
        }
        break;
    }
    // unwind loop stack (handleLoop)
    while let Some(mut f) = loop_stack.pop() {
        let loop_break = loops[f.current_loop].break_part;
        handle_loop(env, &mut f, loops)?;
        // FFDec resumes graph traversal at loopBreak after replacing the
        // UniversalLoopItem. That part contains ordinary code after the loop
        // in common AVM2 layouts, so stopping at its BreakItem loses code.
        if let Some(loop_break) = loop_break {
            let mut post_loop_stack = f.pre_loop_stack;
            post_loop_stack
                .set_connected_output(f.parent_list.borrow().len(), Rc::clone(&f.parent_list));
            post_loop_stack.set_preceding_output(None, 0);
            print_graph(
                env,
                visited,
                &mut post_loop_stack,
                all_parts,
                Some(loop_break),
                Some(loop_break),
                stop_part.clone(),
                stop_part_kind.clone(),
                loops,
                throw_states,
                &f.parent_list,
                path,
                recursion_level + 1,
            )?;
        }
    }
    Ok(())
}

/// Everything `handleLoop` needs, mirroring `LoopLocalData` — re-exported
/// pub(crate) for the driver.
pub(crate) struct HandleLoopFrame {
    pub loop_item: It,
    pub current_loop: usize,
    pub parent_list: Output,
    pub body: Output,
    pub loop_type_found: bool,
    pub do_while_candidate: bool,
    pub precontinue_commands: Vec<It>,
}

#[allow(clippy::too_many_arguments)]
fn handle_loop(
    env: &mut GraphEnv,
    f: &mut LoopFrame,
    loops: &mut Vec<LoopData>,
) -> Result<(), String> {
    let loop_id = loops[f.current_loop].id;
    let mut commands: Vec<It> = f.body.borrow().clone();
    process_ifs(&mut commands, !env.do_not_process_ifs);
    process_switches(&mut commands, loop_id);
    process_other(&mut commands, loop_id);
    check_continue_at_the_end(&mut commands, loop_id);
    f.body.borrow_mut().clear();
    f.body.borrow_mut().extend(commands.iter().cloned());
    let mut loop_type_found = f.loop_type_found;
    // DoWhile based on precontinue
    if !loop_type_found && !commands.is_empty() {
        let mut continue_commands1: Vec<Vec<It>> = Vec::new();
        get_continues_commands(&commands, &mut continue_commands1, loop_id);
        if !continue_commands1.is_empty() && f.do_while_candidate {
            // remove the UniversalLoopItem from parent_list
            let pos = find_ptr(&f.parent_list, &f.loop_item)
                .ok_or_else(|| format!("loop {loop_id} item missing from its parent output"))?;
            f.parent_list.borrow_mut().remove(pos);
            let ifi = f.precontinue_commands.pop();
            if let Some(ifi) = ifi {
                let mut expr_list: Vec<It> = f.precontinue_commands.clone();
                let mut invert = false;
                let build = |i: &It| -> Option<(bool, bool)> {
                    if let K::If {
                        on_true, on_false, ..
                    } = &i.borrow().k
                    {
                        let t_break = on_true.len() == 1
                            && matches!(&on_true[0].borrow().k, K::Break { loop_id: lid, .. } if *lid == loop_id as i64);
                        let f_cont = on_false.len() == 1
                            && matches!(&on_false[0].borrow().k, K::Continue { loop_id: lid, .. } if *lid == loop_id as i64);
                        let t_cont = on_true.len() == 1
                            && matches!(&on_true[0].borrow().k, K::Continue { loop_id: lid, .. } if *lid == loop_id as i64);
                        let f_break = on_false.len() == 1
                            && matches!(&on_false[0].borrow().k, K::Break { loop_id: lid, .. } if *lid == loop_id as i64);
                        return Some((t_break && f_cont, t_cont && f_break));
                    }
                    None
                };
                if let Some((tb_fc, tc_fb)) = build(&ifi) {
                    if tb_fc {
                        invert = true;
                    } else if !tc_fb {
                        // neither pattern — Java checks only the first for
                        // invert; proceed with expr as-is
                    }
                }
                let expr = match &ifi.borrow().k {
                    K::If { expression, .. } => {
                        if invert {
                            invert_item(expression)
                        } else {
                            expression.clone()
                        }
                    }
                    _ => return Err("precontinue tail is not an If".to_string()),
                };
                expr_list.push(expr);
                let dw = item::mk(
                    K::DoWhile {
                        loop_id: loop_id as i32,
                        commands: commands.clone(),
                        expression: expr_list,
                    },
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                );
                f.parent_list.borrow_mut().insert(pos, dw);
                loop_type_found = true;
            }
        }
    }
    // Loop with condition at the beginning (While)
    if !loop_type_found && !commands.is_empty() {
        let first = commands[0].clone();
        let parsed = match &first.borrow().k {
            K::If {
                expression,
                on_true,
                on_false,
                ..
            } => Some((expression.clone(), on_true.clone(), on_false.clone())),
            _ => None,
        };
        if let Some((expression, on_true, on_false)) = parsed {
            let mut body_branch: Option<Vec<It>> = None;
            let mut inverted = false;
            let mut breakpos2 = false;
            let mut add_break_item: Option<It> = None;
            if on_true.len() == 1
                && matches!(&on_true[0].borrow().k, K::Break { loop_id: lid, .. } if *lid == loop_id as i64)
            {
                body_branch = Some(on_false.clone());
                inverted = true;
            } else if on_false.len() == 1
                && matches!(&on_false[0].borrow().k, K::Break { loop_id: lid, .. } if *lid == loop_id as i64)
            {
                body_branch = Some(on_true.clone());
            } else if commands.len() == 2
                && matches!(&commands[1].borrow().k, K::Break { .. })
                && on_false.is_empty()
                && !on_true.is_empty()
            {
                let bi = commands[1].clone();
                let other_loop = matches!(&bi.borrow().k, K::Break { loop_id: lid, .. } if *lid != loop_id as i64);
                if on_true.is_empty() {
                    inverted = true;
                }
                body_branch = Some(if inverted {
                    on_false.clone()
                } else {
                    on_true.clone()
                });
                breakpos2 = true;
                if other_loop {
                    add_break_item = Some(bi.clone());
                } else if let Some(bb) = &mut body_branch {
                    if let Some(last) = bb.last() {
                        if !matches!(
                            &last.borrow().k,
                            K::Continue { .. }
                                | K::Break { .. }
                                | K::ReturnValue
                                | K::ReturnVoid
                                | K::Throw
                        ) {
                            bb.push(bi.clone());
                        }
                    }
                }
            }
            if let Some(mut body) = body_branch {
                let pos = find_ptr(&f.parent_list, &f.loop_item)
                    .ok_or_else(|| format!("loop {loop_id} item missing from its parent output"))?;
                f.parent_list.borrow_mut().remove(pos);
                let mut expr = expression.clone();
                if inverted {
                    expr = invert_item(&expr);
                }
                let expr_list = vec![expr];
                let mut new_commands: Vec<It> = Vec::new();
                new_commands.extend(body.drain(..));
                commands.remove(0);
                if breakpos2 {
                    commands.remove(0);
                }
                new_commands.extend(commands.clone());
                check_continue_at_the_end(&mut new_commands, loop_id);
                let mut final_comm: Vec<It> = Vec::new();
                if !f.precontinue_commands.is_empty() {
                    let mut continue_commands: Vec<Vec<It>> = Vec::new();
                    get_continues_commands(&new_commands, &mut continue_commands, loop_id);
                    if continue_commands.is_empty() {
                        new_commands.extend(f.precontinue_commands.clone());
                        f.precontinue_commands.clear();
                    } else if !new_commands.is_empty() && continue_commands.len() == 1 {
                        let tail_breaky = new_commands.last().is_some_and(|i| {
                            matches!(
                                &i.borrow().k,
                                K::Break { .. }
                                    | K::Continue { .. }
                                    | K::ReturnValue
                                    | K::ReturnVoid
                                    | K::Throw
                            )
                        });
                        if tail_breaky {
                            // append precontinue before the trailing continue
                            let pre = std::mem::take(&mut f.precontinue_commands);
                            new_commands
                                .splice(new_commands.len() - 1..new_commands.len() - 1, pre);
                        }
                    }
                    final_comm.extend(f.precontinue_commands.clone());
                }
                let loop_id_i32 = loop_id as i32;
                let enumeration = if final_comm.is_empty() {
                    recognize_enumeration_loop(
                        expr_list.last().expect("loop expression exists"),
                        &mut new_commands,
                    )
                } else {
                    None
                };
                let new_item = if let Some((each, iterator, collection)) = enumeration {
                    item::mk(
                        if each {
                            K::ForEachIn {
                                loop_id: loop_id_i32,
                                iterator,
                                collection,
                                commands: new_commands,
                            }
                        } else {
                            K::ForIn {
                                loop_id: loop_id_i32,
                                iterator,
                                collection,
                                commands: new_commands,
                            }
                        },
                        None,
                        None,
                        item::prec::PRIMARY,
                        None,
                    )
                } else if !final_comm.is_empty() {
                    item::mk(
                        K::For {
                            loop_id: loop_id_i32,
                            first_commands: Vec::new(),
                            expression: Some(expr_list[expr_list.len() - 1].clone()),
                            final_commands: final_comm,
                            commands: new_commands,
                        },
                        None,
                        None,
                        item::prec::PRIMARY,
                        None,
                    )
                } else {
                    item::mk(
                        K::While {
                            loop_id: loop_id_i32,
                            expression: expr_list,
                            commands: new_commands,
                        },
                        None,
                        None,
                        item::prec::PRIMARY,
                        None,
                    )
                };
                f.parent_list.borrow_mut().insert(pos, new_item);
                if let Some(ab) = add_break_item {
                    f.parent_list.borrow_mut().insert(pos + 1, ab);
                }
                loop_type_found = true;
            }
        }
    }
    if !loop_type_found && !f.precontinue_commands.is_empty() {
        commands.extend(f.precontinue_commands.clone());
        f.body.borrow_mut().clear();
        f.body.borrow_mut().extend(commands.iter().cloned());
    }
    // Loop with condition at the end (Do..While)
    if !loop_type_found && !commands.is_empty() {
        let last = commands[commands.len() - 1].clone();
        let parsed = match &last.borrow().k {
            K::If {
                expression,
                on_true,
                on_false,
                ..
            } => Some((expression.clone(), on_true.clone(), on_false.clone())),
            _ => None,
        };
        if let Some((expression, on_true, on_false)) = parsed {
            let mut body_branch: Option<Vec<It>> = None;
            let mut inverted = false;
            if on_true.len() == 1
                && matches!(&on_true[0].borrow().k, K::Break { loop_id: lid, .. } if *lid == loop_id as i64)
            {
                body_branch = Some(on_false.clone());
                inverted = true;
            } else if on_false.len() == 1
                && matches!(&on_false[0].borrow().k, K::Break { loop_id: lid, .. } if *lid == loop_id as i64)
            {
                body_branch = Some(on_true.clone());
            }
            if let Some(mut body) = body_branch {
                if let Some(pos) = find_ptr(&f.parent_list, &f.loop_item) {
                    if pos > usize::MAX - 1 {
                        return Ok(());
                    }
                }
                let pos = find_ptr(&f.parent_list, &f.loop_item);
                if let Some(pos) = pos {
                    let mut expr = expression.clone();
                    if inverted {
                        expr = invert_item(&expr);
                    }
                    check_continue_at_the_end(&mut body, loop_id);
                    if !body.is_empty() {
                        // condition at the beginning — keep the loop as-is
                        loop_type_found = true;
                    } else {
                        commands.remove(commands.len() - 1);
                        let mut new_commands = commands.clone();
                        new_commands.extend(body);
                        let expr_list = vec![expr];
                        check_continue_at_the_end(&mut new_commands, loop_id);
                        let dw = item::mk(
                            K::DoWhile {
                                loop_id: loop_id as i32,
                                commands: new_commands,
                                expression: expr_list,
                            },
                            None,
                            None,
                            item::prec::PRIMARY,
                            None,
                        );
                        f.parent_list.borrow_mut().remove(pos);
                        f.parent_list.borrow_mut().insert(pos, dw);
                        loop_type_found = true;
                    }
                }
            }
        }
    }
    if !loop_type_found {
        check_continue_at_the_end(&mut commands, loop_id);
        f.body.borrow_mut().clear();
        f.body.borrow_mut().extend(commands);
        // keep UniversalLoopItem with its commands
        if let K::UniversalLoop { commands: cmds, .. } = &mut f.loop_item.borrow_mut().k {
            *cmds = f.body.borrow().clone();
        }
    }
    loops[f.current_loop].phase = 2;
    Ok(())
}

/// Reconstruct AS3 `for each (value in collection)` and `for (name in object)`
/// loops from the AVM2 `hasnext2` + `nextvalue`/`nextname` pattern. The old
/// indexed `while` rendering lost the implicit index update performed by
/// `hasnext2`, producing a non-terminating loop.
fn recognize_enumeration_loop(condition: &It, commands: &mut Vec<It>) -> Option<(bool, It, It)> {
    fn local_register(item: &It) -> Option<i32> {
        match item.borrow().k {
            K::LocalReg { reg, .. } => Some(reg),
            _ => None,
        }
    }
    fn local_assignment(item: &It) -> Option<(i32, Option<It>, It)> {
        let (assignment, declared_type) = {
            let borrowed = item.borrow();
            match &borrowed.k {
                K::Declaration { assignment, ty, .. } => (assignment.clone(), ty.clone()),
                K::SetLocal { .. } => (item.clone(), None),
                _ => return None,
            }
        };
        let borrowed = assignment.borrow();
        let K::SetLocal {
            reg,
            ty,
            compound_value: None,
            compound_operator: None,
            hide_value: false,
            ..
        } = &borrowed.k
        else {
            return None;
        };
        Some((
            *reg,
            ty.clone()
                .or(declared_type)
                .or_else(|| borrowed.value.as_ref().map(super::behav::return_type)),
            borrowed.value.as_ref()?.clone(),
        ))
    }
    fn references_temp(item: &It, temp: i32) -> bool {
        let borrowed = item.borrow();
        let matched =
            !matches!(borrowed.k, K::SetTemporary { .. }) && item::temp_index(item) == Some(temp);
        let children = super::behav::sub_items(item);
        drop(borrowed);
        matched || children.iter().any(|child| references_temp(child, temp))
    }

    let condition = item::not_coerced(condition);
    let (index, object) = match &condition.borrow().k {
        K::HasNext { index, obj } => (index.clone(), obj.clone()),
        _ => return None,
    };
    let first = commands.first()?.clone();
    let mut remove_count = 1;
    let mut cast_temp = None;
    let slot_iterator = {
        let borrowed = first.borrow();
        match &borrowed.k {
            // A for-each target may be a lexical field rather than a local.
            // Dynamic keys and evaluated receivers must stay in the loop.
            K::SetProperty { object: Some(object), prop, compound_operator: None, .. }
                if matches!(object.borrow().k, K::FindProperty { .. })
                    && matches!(&prop.borrow().k, K::FullMultiname {
                        name: None, ns: None, resolved: Some(_), .. }) =>
            {
                Some((prop.clone(), borrowed.value.clone()?))
            }
            K::SetSlot {
                slot_name: Some(slot_name),
                scope: Some(scope),
                slot_object,
                slot_index,
                compound_value: None,
                compound_operator: None,
                ty,
                ..
            } if is_activation_receiver(scope) => Some((
                item::mk(
                    K::GetSlot {
                        slot_name: Some(*slot_name),
                        scope: Some(scope.clone()),
                        slot_object: slot_object.clone(),
                        slot_index: *slot_index,
                        slot_ty: ty.clone(),
                    },
                    borrowed.src,
                    borrowed.ls,
                    item::prec::PRIMARY,
                    None,
                ),
                borrowed.value.clone()?,
            )),
            _ => None,
        }
    };
    let (iterator_reg, iterator_type, mut value) = match local_assignment(&first) {
        Some((reg, ty, value)) => (Some(reg), ty, value),
        None if slot_iterator.is_some() => (None, None, slot_iterator.as_ref()?.1.clone()),
        None => {
            let (temp, ref_count, source) = {
                let borrowed = first.borrow();
                let K::SetTemporary {
                    temp, ref_count, ..
                } = &borrowed.k
                else {
                    return None;
                };
                (
                    *temp,
                    *ref_count,
                    item::not_coerced(borrowed.value.as_ref()?),
                )
            };
            // A dup-generated temporary is only folded when its second use is
            // exactly the iterator assignment and no later item observes it.
            if ref_count < 2 || commands.len() < 2 {
                return None;
            }
            let (reg, ty, assigned_value) = local_assignment(&commands[1])?;
            if item::temp_index(&item::not_coerced_no_dup(&assigned_value)) != Some(temp) {
                return None;
            }
            let remaining = commands.get(2..)?;
            if remaining.iter().any(|item| references_temp(item, temp)) {
                // A cast of the copied key can read the iterator directly
                // when it follows the iterator assignment without any writes
                // in between. Keep later uses of the temporary out of this fold.
                let (cast_reg, _, cast) = local_assignment(remaining.first()?)?;
                let cast = item::not_coerced_no_dup(&cast);
                let cast_uses_temp = matches!(
                    &cast.borrow().k,
                    K::BinaryOp { op: BinOp::AsType, left, right, .. }
                        if item::temp_index(&item::not_coerced_no_dup(left)) == Some(temp)
                            && !references_temp(right, temp)
                );
                if cast_reg == reg
                    || !cast_uses_temp
                    || remaining[1..]
                        .iter()
                        .any(|item| references_temp(item, temp))
                {
                    return None;
                }
                cast_temp = Some(temp);
            }
            remove_count = 2;
            (Some(reg), ty, source)
        }
    };
    value = item::not_coerced(&value);
    let (each, value_index, value_object) = match &value.borrow().k {
        K::NextName { index, obj, .. } => (false, index.clone(), obj.clone()),
        K::NextValue { index, obj, .. } => (true, index.clone(), obj.clone()),
        _ => return None,
    };
    if local_register(&index).is_none()
        || local_register(&object).is_none()
        || local_register(&index) != local_register(&value_index)
        || local_register(&object) != local_register(&value_object)
    {
        return None;
    }

    let collection = if cast_temp.is_some() {
        // Preserve an existing user local supplying the hidden cursor.
        let computed = match &object.borrow().k {
            K::LocalReg { computed_value, .. } => computed_value.clone(),
            _ => None,
        };
        computed
            .as_ref()
            .map(item::not_coerced_no_dup)
            .filter(|value| item::local_reg(value).is_some())
            .unwrap_or_else(|| object.clone())
    } else {
        item::through_register(&object)
    };
    if let Some((iterator, _)) = slot_iterator {
        commands.remove(0);
        return Some((each, iterator, collection));
    }
    let iterator_reg = iterator_reg?;
    let iterator = item::mk(
        K::LocalReg {
            reg: iterator_reg,
            computed_value: None,
            ty: iterator_type.clone(),
            computed_result: None,
            is_ct: false,
        },
        first.borrow().src,
        first.borrow().ls,
        item::prec::PRIMARY,
        None,
    );
    if remove_count > 1 {
        // The AVM2 dup temporary shares the nextvalue/nextname node with its
        // additional reads. Once that value becomes the loop iterator, those
        // reads must refer to the iterator instead of the old index registers.
        if let Some(temp) = cast_temp {
            replace_temporary_with_local(
                &commands[remove_count],
                temp,
                iterator_reg,
                iterator_type.as_ref(),
            );
        }
        value.borrow_mut().k = K::LocalReg {
            reg: iterator_reg,
            computed_value: None,
            ty: iterator_type,
            computed_result: None,
            is_ct: false,
        };
    }
    commands.drain(0..remove_count);
    Some((each, iterator, collection))
}

/// AVM2Graph.finalProcess also recognizes enumeration branches whose body
/// returns or jumps straight to the exit, so the CFG has no loop back edge.
fn restore_single_iteration_enumerations(
    items: &mut Vec<It>,
    iterators: &mut Vec<It>,
    insns: &[crate::insn::Insn],
) {
    fn enumeration_branch_is_safe(commands: &[It], cursor: &[i64]) -> bool {
        let mut pending = commands.get(1..).unwrap_or_default().to_vec();
        let mut seen = HashSet::new();
        while let Some(command) = pending.pop() {
            if !seen.insert(Rc::as_ptr(&command)) {
                continue;
            }
            if matches!(
                command.borrow().k,
                K::Break { .. } | K::Continue { .. } | K::Goto { .. } | K::Label { .. }
            ) {
                return false;
            }
            if matches!(command.borrow().k, K::LocalReg { reg, .. } if cursor.contains(&i64::from(reg)))
            {
                return false;
            }
            pending.extend(super::behav::sub_items(&command));
        }
        true
    }

    let mut position = 0;
    while position < items.len() {
        let statement = items[position].clone();
        let branch = {
            let borrowed = statement.borrow();
            // A regular loop may already have consumed the nextvalue or
            // nextname store in print_graph. Track its local just like a
            // single-iteration enumeration restored below.
            if let K::ForEachIn { iterator, .. } | K::ForIn { iterator, .. } = &borrowed.k {
                iterators.push(iterator.clone());
            }
            if let K::If {
                expression,
                on_true,
                on_false,
                ..
            } = &borrowed.k
            {
                Some((expression.clone(), on_true.clone(), on_false.clone()))
            } else {
                None
            }
        };
        if let Some((expression, mut yes, mut no)) = branch {
            let expression = item::not_coerced(&expression);
            let negated = {
                let expression = expression.borrow();
                if matches!(
                    expression.k,
                    K::UnaryOp {
                        op: item::UnOp::Not,
                        ..
                    }
                ) {
                    expression.value.clone()
                } else {
                    None
                }
            };
            let falls_through_to_body = negated.is_some() && no.is_empty();
            let condition = if let Some(condition) = negated {
                std::mem::swap(&mut yes, &mut no);
                if falls_through_to_body && no.last().is_some_and(item::is_exit) {
                    yes.extend_from_slice(&items[position + 1..]);
                }
                condition
            } else {
                expression
            };
            let condition = item::not_coerced(&condition);
            let collection = {
                let condition = condition.borrow();
                match (&condition.k, condition.src) {
                    (K::HasNext { obj, .. }, Some(src)) => {
                        insns.get(src..src + 4).and_then(|window| {
                            let [has_next, branch, first_kill, second_kill] = window else {
                                return None;
                            };
                            // Both hidden enumeration registers must be dead after the
                            // branch, or their updated values cannot be discarded.
                            (has_next.name == "hasnext2"
                                && matches!(branch.name, "iftrue" | "iffalse")
                                && first_kill.name == "kill"
                                && second_kill.name == "kill"
                                && first_kill.values.first() != second_kill.values.first()
                                && first_kill
                                    .values
                                    .first()
                                    .is_some_and(|reg| has_next.values.contains(reg))
                                && second_kill
                                    .values
                                    .first()
                                    .is_some_and(|reg| has_next.values.contains(reg))
                                && enumeration_branch_is_safe(&yes, &has_next.values))
                            .then(|| obj.clone())
                        })
                    }
                    _ => None,
                }
            };
            // Moving the no-item branch after the loop is safe when either
            // the item branch exits the method or the no-item branch is empty.
            let exits = yes.last().is_some_and(item::is_exit);
            if let Some(collection) = collection.filter(|_| exits || no.is_empty()) {
                if let Some((each, iterator, _)) = recognize_enumeration_loop(&condition, &mut yes)
                {
                    if falls_through_to_body {
                        items.truncate(position + 1);
                    }
                    if !exits {
                        yes.push(item::mk(
                            K::Break {
                                loop_id: -1,
                                is_script_end: false,
                            },
                            None,
                            None,
                            item::prec::NOPRECEDENCE,
                            None,
                        ));
                    }
                    iterators.push(iterator.clone());
                    let enumeration = if each {
                        K::ForEachIn {
                            loop_id: -1,
                            iterator,
                            collection,
                            commands: yes,
                        }
                    } else {
                        K::ForIn {
                            loop_id: -1,
                            iterator,
                            collection,
                            commands: yes,
                        }
                    };
                    items[position] =
                        item::mk(enumeration, None, None, item::prec::NOPRECEDENCE, None);
                    items.splice(position + 1..position + 1, no);
                }
            }
        }
        process_nested_lists(&items[position], &mut |sub| {
            restore_single_iteration_enumerations(sub, iterators, insns);
        });
        position += 1;
    }
}

/// A dynamic call takes the same object twice: once to read the function and
/// once as its receiver. A register killed immediately after supplying the
/// receiver can be folded into the property expression.
fn fold_dynamic_call_receivers(items: &mut Vec<It>, insns: &[crate::insn::Insn]) {
    fn fold(assignment: &It, statement: &It, insns: &[crate::insn::Insn]) -> Option<It> {
        let assignment = assignment.borrow();
        let K::SetLocal {
            reg,
            compound_operator: None,
            hide_value: false,
            ..
        } = assignment.k
        else {
            return None;
        };
        let set_pos = assignment.src?;
        if insns.get(set_pos.checked_sub(1)?)?.name != "dup" {
            return None;
        }
        let object = item::through_duplicate(assignment.value.as_ref()?);
        let call = statement.borrow();
        let K::Call {
            receiver: Some(receiver),
            function,
            args,
        } = &call.k
        else {
            return None;
        };
        if !matches!(receiver.borrow().k, K::LocalReg { reg: found, .. } if found == reg) {
            return None;
        }
        let call_pos = call.src?;
        let after_call = insns.get(call_pos + 1)?;
        let kill = if after_call.name == "pop" {
            insns.get(call_pos + 2)?
        } else {
            after_call
        };
        if local_write(insns.get(set_pos)?) != Some(reg)
            || insns.get(call_pos)?.name != "call"
            || kill.name != "kill"
            || kill.values.first().copied() != Some(i64::from(reg))
            || insns.iter().any(|ins| ins.targets.iter().any(|&target| {
                insns[set_pos - 1].offset < target && target <= kill.offset
            }))
        {
            return None;
        }
        let function = function.borrow();
        let K::GetProperty {
            object: Some(base),
            prop,
            ty,
            call_ty,
            is_static,
            null_condition,
        } = &function.k
        else {
            return None;
        };
        if !matches!(base.borrow().k, K::LocalReg { reg: found, .. } if found == reg) {
            return None;
        }
        // The only instructions between saving the receiver and calling it
        // must be the key load, property read, receiver reload and argument loads.
        let [key, get_property, load_receiver, argument_loads @ ..] =
            insns.get(set_pos + 1..call_pos)?
        else {
            return None;
        };
        if get_property.name != "getproperty"
            || function.src != Some(set_pos + 2)
            || local_read(load_receiver) != Some(reg)
            || (key.name != "pushstring" && local_read(key).is_none_or(|key_reg| key_reg == reg))
        {
            return None;
        }
        let mut load_index = 0;
        for arg in args {
            let load = argument_loads.get(load_index)?;
            let first_pos = set_pos + 4 + load_index;
            let arg = arg.borrow();
            if let Some(arg_reg) = local_read(load) {
                if arg_reg == reg || arg.src != Some(first_pos)
                    || !matches!(arg.k, K::LocalReg { reg: found, .. } if found == arg_reg)
                {
                    return None;
                }
                load_index += 1;
            } else if load.name == "getscopeobject" {
                let slot_load = argument_loads.get(load_index + 1)?;
                if slot_load.name != "getslot" || arg.src != Some(first_pos + 1)
                    || !matches!(&arg.k, K::GetSlot { scope: Some(scope), slot_index, .. }
                        if is_activation_receiver(scope)
                            && slot_load.values.first().copied() == Some(i64::from(*slot_index)))
                {
                    return None;
                }
                load_index += 2;
            } else {
                return None;
            }
        }
        if load_index != argument_loads.len() {
            return None;
        }
        let access = item::mk(
            K::GetProperty {
                object: Some(object),
                prop: prop.clone(),
                ty: ty.clone(),
                call_ty: call_ty.clone(),
                is_static: *is_static,
                null_condition: *null_condition,
            },
            function.src,
            function.ls,
            function.precedence,
            None,
        );
        Some(item::mk(
            K::Call {
                receiver: None,
                function: access,
                args: args.clone(),
            },
            call.src,
            call.ls,
            call.precedence,
            None,
        ))
    }

    // Match a call used as the whole RHS, preserving an explicit bytecode
    // coercion around its result instead of treating it as part of the call.
    fn local_call_owner(statement: &It) -> Option<It> {
        let assignment = statement.borrow();
        if !matches!(
            assignment.k,
            K::SetLocal {
                compound_operator: None,
                compound_value: None,
                hide_value: false,
                ..
            }
        ) {
            return None;
        }
        let operand = assignment.value.as_ref()?;
        if matches!(operand.borrow().k, K::Coerce { .. }) {
            Some(operand.clone())
        } else {
            Some(statement.clone())
        }
    }

    fn safe_local_call(assignment: &It, call: &It, insns: &[crate::insn::Insn]) -> Option<()> {
        let assignment = assignment.borrow();
        let K::SetLocal { reg, .. } = assignment.k else {
            return None;
        };
        let save = assignment.src?;
        let call_ip = call.borrow().src?;
        let call_insn = insns.get(call_ip)?;
        let dup = insns.get(save.checked_sub(1)?)?;
        let kill = insns.get(call_ip + 1)?;
        if local_write(insns.get(save)?) != Some(reg)
            || call_insn.name != "call"
            || call_insn.values.first().copied() != Some(0)
            || kill.name != "kill"
            || insns.iter().any(|op| {
                op.targets.iter().any(|&target| dup.offset < target && target <= kill.offset)
            })
            || insns.iter().enumerate().any(|(ip, op)| {
                !(save..=call_ip + 1).contains(&ip)
                    && (local_read(op) == Some(reg)
                        || local_write(op) == Some(reg)
                        || (matches!(
                            op.name,
                            "kill" | "hasnext2" | "inclocal" | "inclocal_i" | "inclocal_p"
                                | "declocal" | "declocal_i" | "declocal_p"
                        ) && op.values.contains(&i64::from(reg))))
            })
        {
            return None;
        }
        Some(())
    }

    for item in items.iter() {
        process_nested_lists(item, &mut |nested| {
            fold_dynamic_call_receivers(nested, insns)
        });
    }
    let mut i = 0;
    while i + 1 < items.len() {
        let pushed = {
            let statement = items[i + 1].borrow();
            if matches!(statement.k, K::Push { .. }) {
                statement.value.clone()
            } else {
                None
            }
        };
        if let Some(pushed) = pushed {
            let wrapped = matches!(pushed.borrow().k, K::Coerce { .. } | K::Convert { .. });
            let candidate = if wrapped { pushed.borrow().value.clone() } else { Some(pushed.clone()) };
            if let Some(call) = candidate.and_then(|call| fold(&items[i], &call, insns)) {
                let owner = if wrapped { pushed } else { items[i + 1].clone() };
                owner.borrow_mut().value = Some(call);
                items.remove(i);
                continue;
            }
        }
        if let Some(owner) = local_call_owner(&items[i + 1]) {
            let expression = owner.borrow().value.clone();
            if let Some(expression) = expression {
                if let Some(call) =
                    safe_local_call(&items[i], &expression, insns)
                        .and_then(|()| fold(&items[i], &expression, insns))
                {
                    owner.borrow_mut().value = Some(call);
                    items.remove(i);
                    continue;
                }
            }
        }
        let return_value = {
            let statement = items[i + 1].borrow();
            if matches!(statement.k, K::ReturnValue) {
                statement.value.clone()
            } else {
                None
            }
        };
        let candidate = return_value.as_ref().unwrap_or(&items[i + 1]);
        if let Some(call) = fold(&items[i], candidate, insns) {
            if return_value.is_some() {
                items[i + 1].borrow_mut().value = Some(call);
            } else {
                items[i + 1] = call;
            }
            items.remove(i);
        } else {
            i += 1;
        }
    }
}

fn fold_property_updates(items: &mut Vec<It>, insns: &[crate::insn::Insn]) {
    fn fold(
        receiver: &It,
        computation: &It,
        write: &It,
        insns: &[crate::insn::Insn],
    ) -> Option<It> {
        let (receiver_pos, computation_pos) = (receiver.borrow().src?, computation.borrow().src?);
        let write = write.borrow();
        let write_pos = write.src?;
        let [load_this, dup, save_receiver, get, update, save_value, load_receiver, load_value, set, kill_value, kill_receiver] =
            insns.get(receiver_pos.checked_sub(2)?..write_pos + 3)?
        else {
            return None;
        };
        let receiver_reg = local_write(save_receiver)?;
        let value_reg = local_write(save_value)?;
        let op = match update.name {
            "increment_i" => item::UnOp::PreIncrement,
            "decrement_i" => item::UnOp::PreDecrement,
            _ => return None,
        };
        if !matches!(receiver.borrow().k, K::SetLocal { reg, .. } if reg == receiver_reg)
            || !matches!(computation.borrow().k, K::SetLocal { reg, .. } if reg == value_reg)
            || receiver_pos + 3 != computation_pos
            || local_read(load_this) != Some(0)
            || dup.name != "dup"
            || get.name != "getproperty"
            || set.name != "setproperty"
            || get.values != set.values
            || local_read(load_receiver) != Some(receiver_reg)
            || local_read(load_value) != Some(value_reg)
            || receiver_reg == value_reg
            || kill_value.name != "kill"
            || kill_receiver.name != "kill"
            || kill_value.values.first().copied() != Some(i64::from(value_reg))
            || kill_receiver.values.first().copied() != Some(i64::from(receiver_reg))
        {
            return None;
        }
        let object = item::through_duplicate(receiver.borrow().value.as_ref()?);
        let K::SetProperty {
            prop,
            ty: Some(ty),
            compound_operator: None,
            is_static: false,
            ..
        } = &write.k
        else {
            return None;
        };
        if !super::behav::type_equals(ty, &super::behav::type_int())
            || !matches!(object.borrow().k, K::This { .. })
            || !matches!(
                prop.borrow().k,
                K::FullMultiname {
                    name: None,
                    ns: None,
                    ..
                }
            )
        {
            return None;
        }
        let access = item::mk(
            K::GetProperty {
                object: Some(object),
                prop: prop.clone(),
                ty: Some(ty.clone()),
                call_ty: None,
                is_static: false,
                null_condition: false,
            },
            Some(receiver_pos + 1),
            write.ls,
            item::prec::PRIMARY,
            None,
        );
        Some(item::mk(
            K::UnaryOp {
                op,
                ty: Some(ty.clone()),
            },
            write.src,
            write.ls,
            item::prec::UNARY,
            Some(access),
        ))
    }
    for item in items.iter() {
        process_nested_lists(item, &mut |nested| fold_property_updates(nested, insns));
    }
    let mut i = 0;
    while i + 2 < items.len() {
        if let Some(update) = fold(&items[i], &items[i + 1], &items[i + 2], insns) {
            items.splice(i..i + 3, [update]);
        }
        i += 1;
    }
}

/// A chained property assignment saves a copy of the right-hand value for
/// the outer write. Match the complete lifetime of that scratch register.
/// Rebuild a long property assignment chain only when its receivers were
/// pushed consecutively before the RHS and its post-RHS bytecode proves that
/// every write uses the same value, in strict stack-pop order. A split chain
/// would re-read the receivers after the RHS and between setter callbacks.
fn fold_long_stack_chained_properties_at(
    items: &[It],
    insns: &[crate::insn::Insn],
) -> Option<usize> {
    fn saved_copy(item: &It) -> Option<(i32, usize, It)> {
        let item = item.borrow();
        let K::SetLocal {
            reg,
            compound_operator: None,
            compound_value: None,
            hide_value: false,
            ..
        } = item.k
        else {
            return None;
        };
        Some((reg, item.src?, item::through_duplicate(item.value.as_ref()?)))
    }

    fn receiver_source(
        write: &It,
        insns: &[crate::insn::Insn],
        expected_write: usize,
        opcode: &str,
    ) -> Option<usize> {
        let insn = insns.get(expected_write)?;
        let write = write.borrow();
        if write.src != Some(expected_write) || insn.name != opcode {
            return None;
        }
        let (object, prop) = match &write.k {
            K::SetProperty {
                object: Some(object),
                prop,
                compound_operator: None,
                compound_value: None,
                ..
            }
            | K::InitProperty {
                object: Some(object),
                prop,
                compound_operator: None,
                compound_value: None,
                ..
            } => (object, prop),
            _ => return None,
        };
        let target = prop.borrow();
        let K::FullMultiname {
            mn, name: None, ns: None, ..
        } = target.k
        else {
            return None;
        };
        if insn.values.first().copied() != Some(i64::from(mn)) {
            return None;
        }

        let receiver = object.borrow();
        let K::GetProperty {
            object: Some(base),
            prop: receiver_prop,
            ..
        } = &receiver.k
        else {
            return None;
        };
        if !matches!(base.borrow().k, K::This { .. } | K::LocalReg { reg: 0, .. }) {
            return None;
        }
        let K::FullMultiname {
            mn: receiver_mn,
            name: None,
            ns: None,
            ..
        } = receiver_prop.borrow().k
        else {
            return None;
        };
        let receiver_ip = receiver.src?;
        let op = insns.get(receiver_ip)?;
        let prev = insns.get(receiver_ip.checked_sub(1)?)?;
        (op.name == "getproperty"
            && op.values.first().copied() == Some(i64::from(receiver_mn))
            && local_read(prev) == Some(0))
        .then_some(receiver_ip)
    }

    let (reg, first_ip, value) = saved_copy(items.first()?)?;
    let first_dup = first_ip.checked_sub(1)?;
    let opcode = insns.get(first_ip + 1)?.name;
    if !matches!(opcode, "setproperty" | "initproperty") {
        return None;
    }
    let mut cursor = 0;
    let mut ip = first_ip;
    let mut writes = Vec::new();
    let mut receiver_ips = Vec::new();
    loop {
        let (copy_reg, copy_ip, _) = saved_copy(items.get(cursor)?)?;
        let [dup, save, _write, reload, kill] = insns.get(ip - 1..ip + 4)? else {
            return None;
        };
        if copy_ip != ip
            || copy_reg != reg
            || dup.name != "dup"
            || local_write(save) != Some(reg)
            || local_read(reload) != Some(reg)
            || kill.name != "kill"
            || kill.values.first().copied() != Some(i64::from(reg))
        {
            return None;
        }
        let write = items.get(cursor + 1)?;
        receiver_ips.push(receiver_source(write, insns, ip + 1, opcode)?);
        writes.push(write.clone());
        cursor += 2;
        if insns.get(ip + 4)?.name == "dup" {
            ip += 5;
        } else {
            let final_write = items.get(cursor)?;
            receiver_ips.push(receiver_source(final_write, insns, ip + 4, opcode)?);
            writes.push(final_write.clone());
            break;
        }
    }

    if writes.len() < 3
        || receiver_ips
            .windows(2)
            .any(|pair| pair[0].checked_sub(2) != Some(pair[1]))
        || !value
            .borrow()
            .src
            .is_some_and(|src| receiver_ips[0] < src && src < first_ip)
    {
        return None;
    }
    // The shared RHS can branch into the initial dup, but no instruction
    // may enter the middle of the otherwise straight-line store sequence.
    let start = insns[first_dup].offset;
    let end = insns[ip + 4].offset;
    if insns
        .iter()
        .any(|i| i.targets.iter().any(|&target| start < target && target <= end))
    {
        return None;
    }

    // In AS3 the outer assignment's receiver is evaluated before its
    // value; nesting reverses the pops and restores the original pushes.
    let mut value = value;
    for write in writes {
        write.borrow_mut().value = Some(value);
        value = write;
    }
    Some(cursor)
}

fn fold_stack_chained_properties(items: &mut Vec<It>, insns: &[crate::insn::Insn]) {
    fn chain_value(copy: &It, inner: &It, outer: &It, insns: &[crate::insn::Insn]) -> Option<It> {
        let copy = copy.borrow();
        let K::SetLocal {
            reg,
            compound_operator: None,
            hide_value: false,
            ..
        } = copy.k
        else {
            return None;
        };
        let ip = copy.src?;
        let [dup, save, inner_write, reload, kill, outer_write] =
            insns.get(ip.checked_sub(1)?..ip + 5)?
        else {
            return None;
        };
        // FFDec SetTypeIns.handleResult folds the two writes when their
        // stack values share a proven duplicate. A super receiver is
        // implicit in AS3; only extend the mixed case to the exact
        // getlocal0/getlocal0/local-source sequence in the bytecode.
        let mixed_super = if outer_write.name == "setsuper" {
            let [outer_receiver, inner_receiver, rhs] = insns.get(ip.checked_sub(4)?..ip - 1)? else {
                return None;
            };
            local_read(outer_receiver) == Some(0)
                && local_read(inner_receiver) == Some(0)
                && local_read(rhs).is_some()
                && matches!(&outer.borrow().k, K::SetSuper { object, .. }
                    if matches!(item::through_duplicate(object).borrow().k, K::This { .. }))
        } else {
            false
        };
        if dup.name != "dup"
            || local_write(save) != Some(reg)
            || !matches!(inner_write.name, "setproperty" | "initproperty")
            || (outer_write.name != inner_write.name && !mixed_super)
            || local_read(reload) != Some(reg)
            || kill.name != "kill"
            || kill.values.first().copied() != Some(i64::from(reg))
        {
            return None;
        }

        fn is_direct_write(item: &It, ip: usize) -> bool {
            let item = item.borrow();
            item.src == Some(ip)
                && matches!(&item.k,
                    K::SetProperty { prop, compound_operator: None, compound_value: None, .. }
                        | K::InitProperty { prop, compound_operator: None, compound_value: None, .. }
                        | K::SetSuper { prop, compound_operator: None, compound_value: None, .. }
                        if matches!(prop.borrow().k, K::FullMultiname { name: None, ns: None, .. })
                )
        }
        if !is_direct_write(inner, ip + 1) || !is_direct_write(outer, ip + 4) {
            return None;
        }
        let value = item::through_duplicate(copy.value.as_ref()?);
        if mixed_super {
            // The validated raw receiver is getlocal0. The renderer
            // prints an implicit super receiver, so retaining the dup
            // wrapper here would appear to keep a dead temp alive.
            if let K::SetSuper { object, .. } = &mut outer.borrow_mut().k {
                *object = item::through_duplicate(object);
            }
        }
        Some(value)
    }
    for item in items.iter() {
        process_nested_lists(item, &mut |nested| {
            fold_stack_chained_properties(nested, insns)
        });
    }
    let mut i = 0;
    while i + 2 < items.len() {
        if let Some(last) = fold_long_stack_chained_properties_at(&items[i..], insns) {
            items.drain(i..i + last);
            i += 1;
            continue;
        }
        let inner = items[i + 1].clone();
        let outer = &items[i + 2];
        if let Some(value) = chain_value(&items[i], &inner, outer, insns) {
            inner.borrow_mut().value = Some(value);
            outer.borrow_mut().value = Some(inner);
            items.drain(i..i + 2);
        }
        i += 1;
    }
}

/// Recover a duplicate of a directly constructed value that passes through
/// InitProperty before it is assigned to an already declared typed local.
fn fold_typed_construction_chains(
    items: &mut Vec<It>,
    insns: &[crate::insn::Insn],
    inherited: &HashMap<i32, It>,
) {
    fn local_set(item: &It) -> Option<(i32, usize)> {
        let item = item.borrow();
        match item.k {
            K::SetLocal {
                reg,
                compound_operator: None,
                compound_value: None,
                hide_value: false,
                ..
            } => Some((reg, item.src?)),
            _ => None,
        }
    }

    fn from_saved_copy(expression: &It, temp: i32, constructor_ip: usize) -> bool {
        let mut value = item::through_duplicate(expression);
        let coerced = {
            let b = value.borrow();
            if matches!(b.k, K::Coerce { .. }) {
                b.value.clone()
            } else {
                None
            }
        };
        if let Some(coerced) = coerced {
            value = item::through_duplicate(&coerced);
        }
        let b = value.borrow();
        matches!(b.k, K::LocalReg { reg, .. } if reg == temp)
            || (matches!(b.k, K::ConstructProp { .. }) && b.src == Some(constructor_ip))
    }

    fn candidate(
        copy: &It,
        inner: &It,
        outer: &It,
        insns: &[crate::insn::Insn],
        declared: &HashMap<i32, It>,
    ) -> Option<It> {
        let copy = match &copy.borrow().k {
            K::Declaration { assignment, .. } => assignment.clone(),
            _ => copy.clone(),
        };
        let (temp, ip) = local_set(&copy)?;
        let (dest, outer_ip) = local_set(outer)?;
        let ty = declared.get(&dest)?;
        let [receiver, find, construct, dup, save, write, reload, kill, coerce, store] =
            insns.get(ip.checked_sub(4)?..ip + 6)?
        else {
            return None;
        };
        let class = *construct.values.first()?;
        if local_read(receiver) != Some(0)
            || find.name != "findpropstrict"
            || find.values.first().copied() != Some(class)
            || construct.name != "constructprop"
            || construct.values.get(1).copied() != Some(0)
            || dup.name != "dup"
            || temp == 0
            || temp == dest
            || local_write(save) != Some(temp)
            || write.name != "initproperty"
            || local_read(reload) != Some(temp)
            || kill.name != "kill"
            || kill.values.first().copied() != Some(i64::from(temp))
            || coerce.name != "coerce"
            || coerce.values.first().copied() != Some(class)
            || outer_ip != ip + 5
            || local_write(store) != Some(dest)
            || insns.iter().any(|i| i.targets.iter().any(|&target| {
                receiver.offset < target && target <= store.offset
            }))
        {
            return None;
        }
        // A declaration for a reused AVM2 register cannot be discarded.
        if insns.iter().enumerate().any(|(i, op)| {
            !(ip..=ip + 3).contains(&i)
                && (local_read(op) == Some(temp)
                    || local_write(op) == Some(temp)
                    || (matches!(
                        op.name,
                        "kill" | "inclocal" | "inclocal_i" | "declocal" | "declocal_i"
                            | "inclocal_p" | "declocal_p" | "hasnext2"
                    ) && op.values.contains(&i64::from(temp))))
        }) {
            return None;
        }
        let value = item::through_duplicate(copy.borrow().value.as_ref()?);
        {
            let constructed = value.borrow();
            let K::ConstructProp { prop, args, .. } = &constructed.k else {
                return None;
            };
            if constructed.src != Some(ip - 2)
                || !args.is_empty()
                || !super::behav::type_equals(prop, ty)
            {
                return None;
            }
        }
        if !from_saved_copy(outer.borrow().value.as_ref()?, temp, ip - 2) {
            return None;
        }
        let inner = inner.borrow();
        let K::InitProperty {
            object: Some(object),
            prop,
            compound_operator: None,
            compound_value: None,
            ..
        } = &inner.k
        else {
            return None;
        };
        if inner.src != Some(ip + 1)
            || !from_saved_copy(inner.value.as_ref()?, temp, ip - 2)
            || !matches!(item::through_duplicate(object).borrow().k, K::This { .. })
            || !matches!(
                prop.borrow().k,
                K::FullMultiname { mn, name: None, ns: None, .. }
                    if write.values.first().copied() == Some(i64::from(mn))
            )
        {
            return None;
        }
        Some(value)
    }

    let mut declared = inherited.clone();
    let mut i = 0;
    while i < items.len() {
        if let [copy, inner, outer, ..] = &items[i..] {
            if let Some(value) = candidate(copy, inner, outer, insns, &declared) {
                inner.borrow_mut().value = Some(value);
                outer.borrow_mut().value = Some(inner.clone());
                items.drain(i..i + 2);
                i += 1;
                continue;
            }
        }
        process_nested_lists(&items[i], &mut |nested| {
            fold_typed_construction_chains(nested, insns, &declared);
        });
        if let K::Declaration { assignment, ty: Some(ty), .. } = &items[i].borrow().k {
            if let K::SetLocal { reg, .. } = assignment.borrow().k {
                declared.insert(reg, ty.clone());
            }
        }
        i += 1;
    }
}

/// FFDec's SetTypeIns.handleResult follows the same duplicate through
/// convert_d. Fold only a Number-to-Number conversion, where the stored
/// local and the property observe the same value, and only if a declaration
/// in the enclosing list already binds the assignment target.
fn fold_number_local_property_chains(
    items: &mut Vec<It>,
    insns: &[crate::insn::Insn],
    declared: &HashSet<i32>,
) {
    fn plain_local(item: &It) -> Option<(i32, usize, It)> {
        let item = item.borrow();
        let K::SetLocal {
            reg,
            compound_value: None,
            compound_operator: None,
            hide_value: false,
            ..
        } = item.k
        else {
            return None;
        };
        Some((reg, item.src?, item.value.as_ref()?.clone()))
    }

    fn candidate(
        copy: &It,
        inner: &It,
        outer: &It,
        insns: &[crate::insn::Insn],
        declared: &HashSet<i32>,
    ) -> Option<It> {
        let copy = match &copy.borrow().k {
            K::Declaration { assignment, .. } => assignment.clone(),
            _ => copy.clone(),
        };
        let (temp_reg, ip, value) = plain_local(&copy)?;
        let (dest_reg, inner_ip, conversion) = plain_local(inner)?;
        let [read_receiver, get_receiver, read_rhs, dup, save, convert, set, reload, kill, write] =
            insns.get(ip.checked_sub(4)?..ip + 6)?
        else {
            return None;
        };
        let rhs_reg = local_read(read_rhs)?;
        if local_read(read_receiver) != Some(0)
            || get_receiver.name != "getproperty"
            || !declared.contains(&dest_reg)
            || !declared.contains(&rhs_reg)
            || temp_reg == dest_reg
            || temp_reg == rhs_reg
            || dup.name != "dup"
            || local_write(save) != Some(temp_reg)
            || convert.name != "convert_d"
            || inner_ip != ip + 2
            || local_write(set) != Some(dest_reg)
            || local_read(reload) != Some(temp_reg)
            || kill.name != "kill"
            || kill.values.first().copied() != Some(i64::from(temp_reg))
            || write.name != "setproperty"
            || insns.iter().any(|i| i.targets.iter().any(|&target| {
                read_receiver.offset < target && target <= write.offset
            }))
        {
            return None;
        }
        if !matches!(&conversion.borrow().k, K::Convert { ty } if
            super::behav::type_equals(ty, &super::behav::type_number()))
        {
            return None;
        }
        let value = item::through_duplicate(&value);
        if !matches!(value.borrow().k, K::LocalReg { reg, .. } if reg == rhs_reg)
            || !super::behav::type_equals(
                &super::behav::return_type(&value),
                &super::behav::type_number(),
            )
        {
            return None;
        }

        let outer = outer.borrow();
        let K::SetProperty {
            object: Some(receiver),
            prop,
            compound_value: None,
            compound_operator: None,
            ..
        } = &outer.k
        else {
            return None;
        };
        if outer.src != Some(ip + 5)
            || receiver.borrow().src != Some(ip - 3)
            || !matches!(&receiver.borrow().k, K::GetProperty { prop, .. } if
                matches!(prop.borrow().k, K::FullMultiname { mn, name: None, ns: None, .. }
                    if get_receiver.values.first().copied() == Some(i64::from(mn))))
            || !matches!(prop.borrow().k, K::FullMultiname { mn, name: None, ns: None, .. }
                    if write.values.first().copied() == Some(i64::from(mn)))
        {
            return None;
        }
        Some(value)
    }

    let mut declared = declared.clone();
    let mut i = 0;
    while i < items.len() {
        if let [copy, inner, outer, ..] = &items[i..] {
            if let Some(value) = candidate(copy, inner, outer, insns, &declared) {
                inner.borrow_mut().value = Some(value);
                outer.borrow_mut().value = Some(inner.clone());
                items.drain(i..i + 2);
                i += 1;
                continue;
            }
        }
        process_nested_lists(&items[i], &mut |nested| {
            fold_number_local_property_chains(nested, insns, &declared);
        });
        if let K::Declaration { assignment, ty: Some(ty), .. } = &items[i].borrow().k {
            if super::behav::type_equals(ty, &super::behav::type_number()) {
                if let K::SetLocal { reg, .. } = assignment.borrow().k {
                    declared.insert(reg);
                }
            }
        }
        i += 1;
    }
}

fn find_ptr(list: &Output, item: &It) -> Option<usize> {
    list.borrow().iter().position(|i| Rc::ptr_eq(i, item))
}

fn can_handle_loop(env: &GraphEnv, loops: &[LoopData], part: PKey) -> bool {
    let Some(to_be_loop) = loops
        .iter()
        .find(|loop_| loop_.continue_part == Some(part) && loop_.phase == 0)
    else {
        return true;
    };
    for (index, exception) in env.ctx.body.exceptions.iter().enumerate() {
        if env.parsed_exceptions.contains(&index) {
            continue;
        }
        let Some(start) = exception_offset_to_pos(env.insns, exception.start as usize) else {
            continue;
        };
        let Some(end) = exception_offset_to_pos(env.insns, exception.end as usize) else {
            continue;
        };
        if start != part.0 as usize {
            continue;
        }
        if to_be_loop
            .back_edges
            .iter()
            .any(|back_edge| back_edge.0 < start as i64 || back_edge.0 >= end as i64)
        {
            return true;
        }
        return false;
    }
    true
}

/// Re-emit a small shared acyclic suffix on mutually exclusive paths.
/// Charge every occurrence, including each path through a diamond. A
/// cycle therefore exhausts the budget and keeps the normal goto path.
fn replayable_tail(env: &GraphEnv, part: PKey, loops: &[LoopData]) -> bool {
    if !env.ctx.body.exceptions.is_empty() { return false; }
    let mut budget = 128usize;
    let mut pending = vec![part];
    while let Some(block) = pending.pop() {
        if block != part && loops.iter().any(|l| l.phase == 1 && l.break_part == Some(block)) {
            continue;
        }
        let Some(code) = env.insns.get(block.0 as usize..=block.1 as usize)
            .filter(|code| !code.is_empty() && code.len() <= budget)
        else { return false };
        budget -= code.len();
        if code.iter().any(|i| matches!(i.name,
            "pushscope" | "pushwith" | "popscope" | "newactivation" | "newcatch" | "newfunction"
        )) { return false; }
        if matches!(code.last().unwrap().name, "returnvoid" | "returnvalue" | "throw") {
            continue;
        }
        let next = next_parts(env.g, block);
        if !(1..=2).contains(&next.len()) { return false; }
        pending.extend(next);
    }
    true
}

fn can_handle_visited(env: &GraphEnv, part: PKey) -> bool {
    !env.ctx
        .body
        .exceptions
        .iter()
        .enumerate()
        .any(|(index, ex)| {
            !env.parsed_exceptions.contains(&index)
                && exception_offset_to_pos(env.insns, ex.start as usize) == Some(part.0 as usize)
                && !catch_ids_at_part(env, part).is_empty()
        })
}

struct CheckTryResult {
    item: It,
    after_part: Option<PKey>,
    trailing_commands: Vec<It>,
}

fn exception_offset_to_pos(insns: &[crate::insn::Insn], address: usize) -> Option<usize> {
    if let Some((pos, _)) = insns
        .iter()
        .enumerate()
        .find(|(_, ins)| ins.offset == address)
    {
        return Some(pos);
    }
    if address == insns.last().map_or(0, |ins| ins.next) {
        return Some(insns.len());
    }
    insns.iter().position(|ins| ins.offset > address)
}

/// AVM2Graph.getCatchedExceptionIds. Consume the widest region first.
/// Inline finally handlers enclose the typed catch of the same range.
fn catch_ids_at_part(env: &GraphEnv, part: PKey) -> Vec<usize> {
    let mut max_end: Option<usize> = None;
    let mut matching = Vec::new();
    for (index, ex) in env.ctx.body.exceptions.iter().enumerate() {
        if env.parsed_exceptions.contains(&index)
            || exception_offset_to_pos(env.insns, ex.start as usize) != Some(part.0 as usize)
        {
            continue;
        }
        let Some(end) = exception_offset_to_pos(env.insns, ex.end as usize) else {
            continue;
        };
        match max_end {
            Some(current) if end < current => {}
            Some(current) if end == current => matching.push(index),
            _ => {
                max_end = Some(end);
                matching.clear();
                matching.push(index);
            }
        }
    }
    if let Some(&outer) = matching.iter().rev().find(|&&id| {
        matches!(env.handlers[id], Handler::Finally { .. } | Handler::Inline)
    }) {
        vec![outer]
    } else {
        matching
    }
}

fn unclassified_exception_at_part(
    exceptions: &[swfdec_abc::model::ExceptionInfo],
    insns: &[crate::insn::Insn],
    parsed_exceptions: &HashSet<usize>,
    part: PKey,
) -> Option<usize> {
    exceptions
        .iter()
        .enumerate()
        .find_map(|(index, exception)| {
            (!parsed_exceptions.contains(&index)
                && exception.type_index == 0
                && exception.name_index == 0
                && !insns.iter().any(|ins| ins.offset == exception.target as usize)
                && exception_offset_to_pos(insns, exception.start as usize)
                    == Some(part.0 as usize))
            .then_some(index)
        })
}

#[allow(clippy::too_many_arguments)]
/// Discover the normal fallthrough jump without scanning into a handler or
/// skipping executable instructions. ABC exception ranges are end-exclusive.
fn skip_catch_jump_target(
    insns: &[crate::insn::Insn],
    end_pos: usize,
    first_catch_pos: usize,
) -> Option<usize> {
    insns
        .get(end_pos..first_catch_pos)?
        .iter()
        .find(|insn| !matches!(insn.name, "debug" | "debugline" | "debugfile"))
        .filter(|insn| insn.is_jump())?
        .target()
}

fn check_try(
    env: &mut GraphEnv,
    visited: &mut HashSet<PKey>,
    stack: &mut Stack,
    all_parts: &[PKey],
    loops: &mut Vec<LoopData>,
    throw_states: &mut [ThrowState],
    part: PKey,
    stop_part: &[PKey],
    stop_part_kind: &[StopPartKind],
    path: &str,
    recursion_level: usize,
) -> Result<Option<CheckTryResult>, String> {
    if let Some(exception_id) = unclassified_exception_at_part(
        &env.ctx.body.exceptions,
        env.insns,
        &env.parsed_exceptions,
        part,
    ) {
        return Err(format!(
            "AVM2 exception {exception_id} at part {part:?} has no type or name; catch-all versus finally requires finally preanalysis"
        ));
    }
    let exception_ids = catch_ids_at_part(env, part);
    if exception_ids.is_empty() {
        return Ok(None);
    }
    let Some(start_pos) = exception_offset_to_pos(
        env.insns,
        env.ctx.body.exceptions[exception_ids[0]].start as usize,
    ) else {
        return Ok(None);
    };
    let Some(end_pos) = exception_offset_to_pos(
        env.insns,
        env.ctx.body.exceptions[exception_ids[0]].end as usize,
    ) else {
        return Ok(None);
    };

    let mut catch_parts = Vec::with_capacity(exception_ids.len());
    let mut first_catch_pos = env.insns.len();
    for exception_id in &exception_ids {
        let ex = env.ctx.body.exceptions[*exception_id];
        let Some(target_pos) = exception_offset_to_pos(env.insns, ex.target as usize) else {
            continue;
        };
        first_catch_pos = first_catch_pos.min(target_pos);
        if let Some(target) = env.g.search_part_in(target_pos as i64, all_parts) {
            catch_parts.push(target);
        }
    }
    if catch_parts.is_empty() {
        return Ok(None);
    }

    for exception_id in &exception_ids {
        env.parsed_exceptions.insert(*exception_id);
        for state in throw_states.iter_mut() {
            if state.exception_id == *exception_id as i32 {
                state.state = 1;
            }
        }
    }

    let handler = env.handlers[exception_ids[0]];
    let mut common_candidates = vec![part];
    common_candidates.extend(catch_parts.iter().copied());
    let mut after_part = get_common_part(
        env.g,
        &common_candidates,
        loops,
        throw_states,
        env.insns.len(),
    );
    if after_part == Some(part) {
        after_part = None;
    }
    if after_part.is_none() {
        after_part = get_reachable_parts(env.g, part, loops, throw_states, env.insns.len())
            .into_iter()
            .find(|candidate| {
                let start = candidate.0 as usize;
                start < start_pos || start >= end_pos
            });
    }
    if after_part.is_none() && handler == Handler::Catch {
        // A protected path ending in return/throw has no common successor
        // with the catch. walkCatchParts split the handler at the popscope
        // that leaves the catch scope, so its unique fall-through belongs
        // after the try. This also handles nested catches in that handler.
        let mut exits = HashSet::new();
        for state in throw_states.iter().filter(|s| {
            exception_ids.contains(&(s.exception_id as usize))
        }) {
            for &block in &state.catch_parts {
                if !env.insns.get(block.1 as usize).is_some_and(|i| i.name == "popscope") {
                    continue;
                }
                for next in next_parts(env.g, block) {
                    if next.0 == block.1 + 1 && !state.catch_parts.contains(&next) {
                        exits.insert(next);
                    }
                }
            }
        }
        if exits.len() == 1 {
            after_part = exits.into_iter().next();
        }
    }

    // The instruction at the end of the protected range often jumps over
    // the handlers. The shared continuation is its target when the handlers
    // also reach it. Stopping at the jump itself only stops the try path.
    if let Some(continuation) = skip_catch_jump_target(env.insns, end_pos, first_catch_pos)
        .and_then(|offset| exception_offset_to_pos(env.insns, offset))
        .and_then(|pos| env.g.search_part_in(pos as i64, all_parts))
        .filter(|target| {
            target.0 > end_pos as i64
                && catch_parts.iter().all(|handler| {
                    handler.0 < target.0 && leads_to(env.g, *handler, *target, loops, &[], false)
                })
                && !stop_part.contains(target)
        })
    {
        after_part = Some(continuation);
    }

    if let Handler::Finally { entry, .. } = handler {
        after_part = Some(env.g.search_part_in(entry as i64, all_parts)
            .ok_or_else(|| format!("missing finally entry at instruction {entry}"))?);
    } else if handler == Handler::Inline {
        // SWFTools includes the normal cleanup jump *inside* the protected
        // range. A nested typed catch is not a normal continuation, even
        // though it is reachable by following exception edges.
        if let Some(target) = env.insns.get(start_pos..end_pos)
            .and_then(|range| range.iter().rev().find(|ins| {
                !matches!(ins.name, "nop" | "debugline" | "debugfile" | "debug")
            }))
            .filter(|ins| ins.is_jump())
            .and_then(|ins| ins.target())
            .and_then(|addr| exception_offset_to_pos(env.insns, addr))
            .filter(|&ip| ip > first_catch_pos)
            .and_then(|ip| env.g.search_part_in(ip as i64, all_parts))
        {
            after_part = Some(target);
        }
    }
    let mut try_stops = stop_part.to_vec();
    let mut try_stop_kinds = stop_part_kind.to_vec();
    if let Some(after) = after_part {
        try_stops.push(after);
        try_stop_kinds.push(StopPartKind::Other);
    }
    let try_output: Output = Rc::new(RefCell::new(Vec::new()));
    let mut try_stack = stack.clone_stack();
    env.entering_try = Some(part);
    print_graph(
        env,
        visited,
        &mut try_stack,
        all_parts,
        None,
        Some(part),
        try_stops,
        try_stop_kinds,
        loops,
        throw_states,
        &try_output,
        path,
        recursion_level + 1,
    )?;

    if let Handler::Finally { after, .. } = handler {
        let mut final_stops = stop_part.to_vec();
        let mut final_kinds = stop_part_kind.to_vec();
        let continuation = env.g.search_part_in(after as i64, all_parts);
        // A finally whose every path returns has no reachable dispatch.
        if let Some(next) = continuation {
            final_stops.push(next);
            final_kinds.push(StopPartKind::Other);
        }
        let final_output: Output = Rc::new(RefCell::new(Vec::new()));
        let mut final_stack = stack.clone_stack();
        final_stack.clear();
        print_graph(
            env, visited, &mut final_stack, all_parts, None, after_part,
            final_stops, final_kinds, loops, throw_states, &final_output,
            path, recursion_level + 1,
        )?;
        final_stack.finish_block(&final_output, true);
        for state in throw_states.iter_mut() {
            if state.exception_id == exception_ids[0] as i32 {
                state.state = 2;
            }
        }
        let mut try_commands = try_output.borrow().clone();
        let mut finally_commands = final_output.borrow().clone();
        process_ifs(&mut try_commands, !env.do_not_process_ifs);
        process_ifs(&mut finally_commands, !env.do_not_process_ifs);
        if finally_commands.is_empty() {
            return Err(format!("empty or unresolved finally at {after_part:?}"));
        }
        // A single enclosed try/catch is the ASC encoding of a combined
        // try/catch/finally. Nested finally blocks must stay nested.
        let combined = try_commands.len() == 1 && matches!(
            &try_commands[0].borrow().k,
            K::Try { finally_commands, .. } if finally_commands.is_empty()
        );
        let item = if combined {
            let inner = try_commands.remove(0);
            if let K::Try { finally_commands: commands, .. } = &mut inner.borrow_mut().k {
                *commands = finally_commands;
            }
            inner
        } else {
            item::mk(K::Try {
                try_commands,
                catch_exceptions: vec![],
                catch_names: vec![],
                catch_types: vec![],
                catch_commands: vec![],
                finally_commands,
                fin_catch_name: None,
            }, None, None, item::prec::PRIMARY, None)
        };
        return Ok(Some(CheckTryResult { item, after_part: continuation, trailing_commands: vec![] }));
    }
    let mut catch_commands = Vec::with_capacity(exception_ids.len());
    let mut catch_names = Vec::with_capacity(exception_ids.len());
    let mut catch_types = Vec::with_capacity(exception_ids.len());
    for exception_id in &exception_ids {
        let ex = env.ctx.body.exceptions[*exception_id];
        let Some(target_pos) = exception_offset_to_pos(env.insns, ex.target as usize) else {
            continue;
        };
        let Some(target_part) = env.g.search_part_in(target_pos as i64, all_parts) else {
            continue;
        };
        let name = if ex.name_index == 0 {
            "_loc_e_".to_string()
        } else {
            env.ctx.mn_name(ex.name_index)
        };
        let type_name = if ex.type_index == 0 {
            "*".to_string()
        } else {
            // Preserve the namespace until class-level import resolution.
            crate::classgen::type_name(env.ctx.abc, ex.type_index)
        };
        let exception_item = item::mk(
            K::Exception {
                exception: *exception_id as i32,
                catch_all: ex.type_index == 0 && ex.name_index == 0,
                name: name.clone(),
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );
        let mut catch_stack = stack.clone_stack();
        catch_stack.clear();
        catch_stack.push(exception_item);
        let catch_output: Output = Rc::new(RefCell::new(Vec::new()));
        let mut catch_stops = stop_part.to_vec();
        let mut catch_stop_kinds = stop_part_kind.to_vec();
        if let Some(after) = after_part {
            catch_stops.push(after);
            catch_stop_kinds.push(StopPartKind::Other);
        }
        // AVM2 resets the method-local scope chain on an exception edge.
        // The handler prologue reconstructs it, including its newcatch scope.
        let saved_scopes = std::mem::take(&mut env.ctx.local_scope_stack);
        print_graph(
            env,
            visited,
            &mut catch_stack,
            all_parts,
            None,
            Some(target_part),
            catch_stops,
            catch_stop_kinds,
            loops,
            throw_states,
            &catch_output,
            path,
            recursion_level + 1,
        )?;
        env.ctx.local_scope_stack = saved_scopes;
        catch_stack.finish_block(&catch_output, true);
        let mut catch_body = catch_output.borrow().clone();
        let exception_temp_pos = usize::from(
            catch_body
                .first()
                .is_some_and(|it| matches!(&it.borrow().k, K::With { .. })),
        );
        while catch_body
            .get(exception_temp_pos)
            .is_some_and(is_exception_temporary)
        {
            catch_body.remove(exception_temp_pos);
        }
        catch_commands.push(catch_body);
        catch_names.push(name);
        catch_types.push(type_name);
    }
    for state in throw_states.iter_mut() {
        if exception_ids
            .iter()
            .any(|exception_id| state.exception_id == *exception_id as i32)
        {
            state.state = 2;
        }
    }

    let mut try_commands = try_output.borrow().clone();
    process_ifs(&mut try_commands, !env.do_not_process_ifs);
    for commands in &mut catch_commands {
        process_ifs(commands, !env.do_not_process_ifs);
    }
    let trailing_commands = merge_try_continues(&mut try_commands, &mut catch_commands);
    let try_item = item::mk(
        K::Try {
            try_commands,
            catch_exceptions: exception_ids.iter().map(|i| *i as i32).collect(),
            catch_names,
            catch_types,
            catch_commands,
            finally_commands: Vec::new(),
            fin_catch_name: None,
        },
        None,
        None,
        item::prec::PRIMARY,
        None,
    );
    Ok(Some(CheckTryResult {
        item: try_item,
        after_part,
        trailing_commands,
    }))
}

fn is_exception_temporary(it: &It) -> bool {
    if !matches!(&it.borrow().k, K::SetTemporary { .. }) {
        return false;
    }
    it.borrow()
        .value
        .as_ref()
        .is_some_and(|value| matches!(&value.borrow().k, K::Exception { .. }))
}

fn merge_try_continues(try_commands: &mut Vec<It>, catch_commands: &mut [Vec<It>]) -> Vec<It> {
    let mut blocks: Vec<&mut Vec<It>> = Vec::with_capacity(catch_commands.len() + 1);
    blocks.push(try_commands);
    blocks.extend(catch_commands.iter_mut());
    if blocks.iter().any(|block| {
        !block.last().is_some_and(|last| {
            matches!(
                &last.borrow().k,
                K::ReturnValue
                    | K::ReturnVoid
                    | K::Throw
                    | K::ScriptEnd
                    | K::Continue { .. }
                    | K::Break { .. }
                    | K::Goto { .. }
            )
        })
    }) {
        return Vec::new();
    }
    let mut counts: HashMap<i64, usize> = HashMap::new();
    let mut best: Option<(i64, usize)> = None;
    for block in &blocks {
        if let Some(last) = block.last() {
            if let K::Continue { loop_id } = last.borrow().k {
                let count = counts.entry(loop_id).or_default();
                *count += 1;
                if best.is_none_or(|(_, best_count)| *count > best_count) {
                    best = Some((loop_id, *count));
                }
            }
        }
    }
    let Some((loop_id, _)) = best else {
        return Vec::new();
    };
    for block in &mut blocks {
        if block.last().is_some_and(
            |last| matches!(&last.borrow().k, K::Continue { loop_id: id } if *id == loop_id),
        ) {
            block.pop();
        }
    }
    vec![item::mk(
        K::Continue { loop_id },
        None,
        None,
        item::prec::PRIMARY,
        None,
    )]
}

fn is_single_linear_transition(g: &PartGraph, from: PKey, to: PKey) -> bool {
    let from_index = g.index_of(from);
    let to_index = g.index_of(to);
    g.parts[from_index].nexts.as_slice() == [to_index]
        && g.parts[to_index].refs.as_slice() == [from_index]
}

fn contains_stack_operations(root: &It) -> bool {
    let mut pending = vec![root.clone()];
    let mut seen = HashSet::new();
    while let Some(item) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&item) as usize) {
            continue;
        }
        if matches!(
            item.borrow().k,
            K::Pop { .. }
                | K::Push { .. }
                | K::Swap
                | K::Duplicate { .. }
                | K::DuplicateSource { .. }
        ) {
            return true;
        }
        pending.extend(super::behav::sub_items(&item));
    }
    false
}

// Debug builds sometimes target the line marker just before the shared
// exit. Only cross linear metadata blocks, never a jump or a stack effect.
fn shared_predicate_exit(
    graph: &PartGraph,
    code: &[crate::insn::Insn],
    shared: PKey,
    join: PKey,
) -> bool {
    let exits = next_parts(graph, shared);
    let [exit] = exits.as_slice() else { return false };
    if *exit == join {
        return true;
    }
    let (earlier, later) = if exit.0 < join.0 { (*exit, join) } else { (join, *exit) };
    earlier.0 >= 0 && earlier.1 + 1 == later.0
        && next_parts(graph, earlier) == [later]
        && code.get(earlier.0 as usize..=earlier.1 as usize).is_some_and(|instructions| {
            instructions.iter().all(|i| matches!(i.name, "debugline" | "debugfile" | "label" | "nop"))
        })
}

// Restrict speculative predicate translation to stack-only instructions.
fn simple_predicate(code: &[crate::insn::Insn]) -> bool {
    let Some((branch, args)) = code.split_last() else { return false };
    let arity = match branch.name {
        "iftrue" | "iffalse" => 1,
        "ifeq" | "ifne" | "ifstricteq" | "ifstrictne" | "iflt" | "ifgt" | "ifle" | "ifge" => 2,
        _ => return false,
    };
    args.len() == arity && args.iter().all(|i| matches!(i.name,
        "getlocal" | "getlocal0" | "getlocal1" | "getlocal2" | "getlocal3"
        | "pushstring" | "pushbyte" | "pushshort" | "pushint" | "pushuint"
        | "pushtrue" | "pushfalse" | "pushnull" | "pushundefined"))
}

fn next_parts(g: &PartGraph, part: PKey) -> Vec<PKey> {
    g.parts[g.index_of(part)]
        .nexts
        .iter()
        .map(|&n| part_key(&g.parts[n]))
        .collect()
}

/// Recover a source-level switch selector from a compiler-generated ternary
/// that maps strict-equality checks against one local register to lookup keys.
/// Only literals and const traits with an encoded default value are accepted,
/// so folding cannot move getter calls or other side effects into case labels.
fn lookup_selector_chain(
    switched_object: &It,
    abc_names: Option<(&Abc, &Names<'_>)>,
) -> Option<(It, Vec<(i32, It)>, i32)> {
    lookup_selector_chain_with_static_consts(switched_object, abc_names, &Default::default())
}

fn lookup_selector_chain_with_static_consts(
    switched_object: &It,
    abc_names: Option<(&Abc, &Names<'_>)>,
    external_static_const_traits: &crate::classgen::StaticConstTraits,
) -> Option<(It, Vec<(i32, It)>, i32)> {
    fn is_constant_getlex(
        item: &It,
        abc_names: Option<(&Abc, &Names<'_>)>,
        external_static_const_traits: &crate::classgen::StaticConstTraits,
    ) -> bool {
        let (Some((abc, names)), K::GetLex { property_name, .. }) = (abc_names, &item.borrow().k)
        else {
            return false;
        };
        if *property_name <= 0 {
            return false;
        }
        let target_name = names.get_name_with_ns(*property_name as u32, true);
        let is_const = |trait_def: &Trait| {
            trait_def.kind & 0x0f == trait_kind::CONST
                && names.get_name_with_ns(trait_def.name, true) == target_name
                && matches!(
                    &trait_def.data,
                    TraitData::Slot { value_index, .. } if *value_index != 0
                )
        };
        let is_local_const = abc
            .scripts
            .iter()
            .flat_map(|script| &script.traits)
            .chain(abc.classes.iter().flat_map(|class| &class.traits))
            .chain(abc.instances.iter().flat_map(|instance| &instance.traits))
            .any(is_const);
        if is_local_const {
            return true;
        }
        let raw = names.get_name_with_ns(*property_name as u32, true).to_raw();
        let Some((owner, property)) = raw.rsplit_once('.') else {
            return false;
        };
        let short_owner = owner.rsplit('.').next().unwrap_or(owner);
        external_static_const_traits.contains(&(owner.to_string(), property.to_string()))
            || external_static_const_traits
                .contains(&(short_owner.to_string(), property.to_string()))
    }

    fn is_static_const_property(
        item: &It,
        abc_names: Option<(&Abc, &Names<'_>)>,
        external_static_const_traits: &crate::classgen::StaticConstTraits,
    ) -> bool {
        let Some((abc, names)) = abc_names else {
            return false;
        };
        let (object, prop, is_static) = {
            let borrowed = item.borrow();
            let K::GetProperty {
                object: Some(object),
                prop,
                is_static,
                ..
            } = &borrowed.k
            else {
                return false;
            };
            (object.clone(), prop.clone(), *is_static)
        };
        let owner = item::through_duplicate(&object);
        let (class_name, short_class_name) = match &owner.borrow().k {
            K::Class { class_name, .. } if *class_name > 0 => {
                let name = names.get_name_with_ns(*class_name as u32, true).to_raw();
                let short = name.rsplit('.').next().unwrap_or(&name).to_string();
                (name, short)
            }
            K::GetLex { property_name, .. } if *property_name > 0 => {
                let name = names.get_name_with_ns(*property_name as u32, true).to_raw();
                let short = name.rsplit('.').next().unwrap_or(&name).to_string();
                (name, short)
            }
            _ => return false,
        };
        let property_name = match &prop.borrow().k {
            K::FullMultiname { mn, .. } if *mn > 0 => names.get_name_with_ns(*mn as u32, true),
            _ => return false,
        };
        let short_property_name = property_name
            .to_raw()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_string();
        if external_static_const_traits.contains(&(class_name.clone(), short_property_name.clone()))
            || external_static_const_traits
                .contains(&(short_class_name.clone(), short_property_name))
        {
            return true;
        }
        if !is_static {
            return false;
        }
        let class_index = abc.instances.iter().position(|instance| {
            names.get_name_with_ns(instance.name, true).to_raw() == class_name
        });
        let Some(class_index) = class_index else {
            return false;
        };
        abc.classes.get(class_index).is_some_and(|class| {
            class.traits.iter().any(|trait_def| {
                trait_def.kind & 0x0f == trait_kind::CONST
                    && names.get_name_with_ns(trait_def.name, true) == property_name
                    && matches!(
                        &trait_def.data,
                        TraitData::Slot { value_index, .. } if *value_index != 0
                    )
            })
        })
    }

    fn is_literal(
        item: &It,
        abc_names: Option<(&Abc, &Names<'_>)>,
        external_static_const_traits: &crate::classgen::StaticConstTraits,
    ) -> bool {
        matches!(
            &item.borrow().k,
            K::Undefined
                | K::Null
                | K::Nan
                | K::DNan
                | K::Bool(_)
                | K::Int(_)
                | K::Double(_)
                | K::Float(_)
                | K::Float4(_)
                | K::Decimal(_)
                | K::Str { .. }
        ) || is_constant_getlex(item, abc_names, external_static_const_traits)
            || is_static_const_property(item, abc_names, external_static_const_traits)
    }

    fn integer(item: &It) -> Option<i32> {
        match item.borrow().k {
            K::Int(value) => Some(value),
            _ => None,
        }
    }

    fn walk(
        item: &It,
        selector: &mut Option<It>,
        cases: &mut Vec<(i32, It)>,
        abc_names: Option<(&Abc, &Names<'_>)>,
        external_static_const_traits: &crate::classgen::StaticConstTraits,
    ) -> Option<i32> {
        let (expression, on_true, on_false) = {
            let borrowed = item.borrow();
            match &borrowed.k {
                K::Ternary {
                    expression,
                    on_true,
                    on_false,
                } => (expression.clone(), on_true.clone(), on_false.clone()),
                _ => return integer(item),
            }
        };
        let (op, left, right) = {
            let borrowed = expression.borrow();
            match &borrowed.k {
                K::BinaryOp {
                    op: op @ (BinOp::StrictEq | BinOp::StrictNeq),
                    left,
                    right,
                    ..
                } => (*op, left.clone(), right.clone()),
                _ => return None,
            }
        };
        let (local, compared) = if matches!(left.borrow().k, K::LocalReg { .. })
            && is_literal(&right, abc_names, external_static_const_traits)
        {
            (left, right)
        } else if matches!(right.borrow().k, K::LocalReg { .. })
            && is_literal(&left, abc_names, external_static_const_traits)
        {
            (right, left)
        } else {
            return None;
        };
        if selector
            .as_ref()
            .is_some_and(|existing| !super::equal::value_equals(existing, &local))
        {
            return None;
        }
        selector.get_or_insert_with(|| local.clone());
        if cases
            .iter()
            .any(|(_, previous)| super::equal::value_equals(previous, &compared))
        {
            return None;
        }

        let (matching_value, continuation) = if op == BinOp::StrictEq {
            (&on_true, &on_false)
        } else {
            (&on_false, &on_true)
        };
        let key = integer(matching_value)?;
        cases.push((key, compared));
        if matches!(continuation.borrow().k, K::Ternary { .. }) {
            walk(
                continuation,
                selector,
                cases,
                abc_names,
                external_static_const_traits,
            )
        } else {
            integer(continuation)
        }
    }

    let mut selector = None;
    let mut cases = Vec::new();
    let fallback = walk(
        switched_object,
        &mut selector,
        &mut cases,
        abc_names,
        external_static_const_traits,
    )?;
    let selector = selector?;
    if cases.is_empty() {
        return None;
    }
    for (index, (key, _)) in cases.iter().enumerate() {
        if *key != index as i32 || *key == fallback {
            return None;
        }
    }
    Some((selector, cases, fallback))
}

/// Fold a proven lookup-index chain into the switch's real selector and case
/// labels. If its generated keys do not fully describe the switch table, keep
/// the original expression intact.
fn fold_lookup_selector(
    switched_object: &mut It,
    case_values: &mut Vec<It>,
    values_mapping: &mut Vec<i32>,
    abc_names: Option<(&Abc, &Names<'_>)>,
) -> Option<(i32, usize)> {
    fold_lookup_selector_with_static_consts(
        switched_object,
        case_values,
        values_mapping,
        abc_names,
        &Default::default(),
    )
}

fn fold_lookup_selector_with_static_consts(
    switched_object: &mut It,
    case_values: &mut Vec<It>,
    values_mapping: &mut Vec<i32>,
    abc_names: Option<(&Abc, &Names<'_>)>,
    external_static_const_traits: &crate::classgen::StaticConstTraits,
) -> Option<(i32, usize)> {
    let Some((selector, cases, fallback)) = lookup_selector_chain_with_static_consts(
        switched_object,
        abc_names,
        external_static_const_traits,
    ) else {
        return None;
    };
    if case_values.len() != values_mapping.len() {
        return None;
    }
    let mut numeric_keys = HashSet::new();
    for value in case_values.iter() {
        if let K::Int(key) = value.borrow().k {
            if !numeric_keys.insert(key) {
                return None;
            }
        }
    }
    if cases.iter().any(|(key, _)| !numeric_keys.contains(key))
        || numeric_keys
            .iter()
            .any(|key| *key != fallback && !cases.iter().any(|(case_key, _)| case_key == key))
    {
        return None;
    }

    let fallback_is_explicit = numeric_keys.contains(&fallback);
    let mut folded_values = Vec::with_capacity(case_values.len());
    let mut folded_mapping = Vec::with_capacity(values_mapping.len());
    for (value, &mapping) in case_values.iter().zip(values_mapping.iter()) {
        let replacement = match value.borrow().k {
            K::Int(key) if key == fallback => {
                item::mk(K::Default, None, None, item::prec::PRIMARY, None)
            }
            K::Int(key) => {
                let Some((_, literal)) = cases.iter().find(|(case_key, _)| *case_key == key) else {
                    return None;
                };
                literal.clone()
            }
            K::Default if fallback_is_explicit => continue,
            K::Default => value.clone(),
            _ => return None,
        };
        folded_values.push(replacement);
        folded_mapping.push(mapping);
    }
    *switched_object = selector;
    *case_values = folded_values;
    *values_mapping = folded_mapping;
    let register = match &switched_object.borrow().k {
        K::LocalReg { reg, .. } => *reg,
        _ => return None,
    };
    Some((register, cases.len()))
}

/// Mirror the useful part of `AVM2Graph.checkSwitch`: when a temporary local
/// only feeds the strict-equality selector chain, move its assigned value
/// directly into the switch and remove the now-redundant assignment.
fn take_single_use_switch_local(
    insns: &[crate::insn::Insn],
    output: &Output,
    register: i32,
    expected_reads: usize,
    switch_instruction: usize,
) -> Option<It> {
    let mut read_positions = Vec::new();
    for (index, insn) in insns.iter().enumerate() {
        let read_register = local_read(insn);
        if read_register == Some(register) {
            read_positions.push(index);
        }
        if matches!(
            insn.name,
            "inclocal" | "inclocal_i" | "declocal" | "declocal_i"
        ) && insn.values.first().copied() == Some(register as i64)
        {
            return None;
        }
        if insn.name == "hasnext2" && insn.values.iter().any(|value| *value == register as i64) {
            return None;
        }
    }
    if read_positions.len() != expected_reads {
        return None;
    }

    let last = output.borrow().last().cloned()?;
    let assignment_instruction = last.borrow().src?;
    if assignment_instruction >= switch_instruction || switch_instruction >= insns.len() {
        return None;
    }
    if local_write(insns.get(assignment_instruction)?) != Some(register) {
        return None;
    }
    if read_positions
        .iter()
        .any(|&index| index <= assignment_instruction || index >= switch_instruction)
    {
        return None;
    }
    let (assigned_register, simple_assignment) = match &last.borrow().k {
        K::SetLocal {
            reg,
            declaration,
            compound_value,
            compound_operator,
            caused_by_dup,
            directly_caused_by_dup,
            ..
        } => (
            *reg,
            declaration.is_none()
                && compound_value.is_none()
                && compound_operator.is_none()
                && !caused_by_dup
                && !directly_caused_by_dup,
        ),
        _ => return None,
    };
    if assigned_register != register || !simple_assignment {
        return None;
    }
    let last_selector_read = *read_positions.last()?;
    for insn in insns.get(assignment_instruction + 1..=last_selector_read)? {
        let write_register = local_write(insn);
        if write_register == Some(register)
            || (insn.name == "kill" && insn.values.first().copied() == Some(register as i64))
            || (matches!(
                insn.name,
                "inclocal" | "inclocal_i" | "declocal" | "declocal_i"
            ) && insn.values.first().copied() == Some(register as i64))
            || (insn.name == "hasnext2"
                && insn.values.iter().any(|value| *value == register as i64))
        {
            return None;
        }
    }
    let assigned_value = last.borrow().value.clone()?;
    output.borrow_mut().pop();
    Some(assigned_value)
}

pub(super) fn local_read(insn: &crate::insn::Insn) -> Option<i32> {
    match insn.name {
        "getlocal" => insn.values.first().copied().map(|value| value as i32),
        "getlocal0" => Some(0),
        "getlocal1" => Some(1),
        "getlocal2" => Some(2),
        "getlocal3" => Some(3),
        _ => None,
    }
}

pub(super) fn local_write(insn: &crate::insn::Insn) -> Option<i32> {
    match insn.name {
        "setlocal" => insn.values.first().copied().map(|value| value as i32),
        "setlocal0" => Some(0),
        "setlocal1" => Some(1),
        "setlocal2" => Some(2),
        "setlocal3" => Some(3),
        _ => None,
    }
}

// FFDec 26.5 Graph.handleSwitch, Graph.java:5889-5909. Java's labeled
// continue still runs the for-loop increment. Only retry the same position
// after moving a strict predecessor there. A successor fixes this position.
fn order_switch_bodies(bodies: &mut [PKey], mut reaches: impl FnMut(PKey, PKey) -> bool) {
    for i in 0..bodies.len() {
        'retry: loop {
            let first = bodies[i];
            for j in i + 1..bodies.len() {
                let second = bodies[j];
                if reaches(second, first) {
                    if reaches(first, second) {
                        continue; // Mutual reachability gives no ordering constraint.
                    }
                    bodies[i..=j].rotate_right(1);
                    continue 'retry;
                }
                if j > i + 1 && reaches(first, second) {
                    bodies[i + 1..=j].rotate_right(1);
                    break;
                }
            }
            break;
        }
    }
}

// AVM2Graph.check: ASC can dispatch through backward ifstricteq edges
// rather than a lookupswitch. Prove the register is a private selector
// temporary and each later test is a single-entry, stack-only comparison.
type StrictSwitch = (It, Vec<It>, Vec<PKey>, Vec<PKey>);

fn strict_switch_chain(
    env: &mut GraphEnv,
    stack: &mut Stack,
    current: &Output,
    part: PKey,
    visited: &HashSet<PKey>,
    stops: &[PKey],
) -> Result<Option<StrictSwitch>, String> {
    if !env.ctx.body.exceptions.is_empty()
        || env.insns.get(part.1 as usize).map(|i| i.name) != Some("ifstricteq")
    {
        return Ok(None);
    }
    let top = stack.peek();
    let (first, reg) = match &top.borrow().k {
        K::BinaryOp { op: BinOp::StrictEq, left, right, .. } => {
            let K::LocalReg { reg, .. } = right.borrow().k else { return Ok(None) };
            (left.clone(), reg)
        }
        _ => return Ok(None),
    };
    let mut values = vec![first];
    let mut predicates = Vec::new();
    let mut targets = Vec::new();
    let mut test = part;
    loop {
        let edges = next_parts(env.g, test);
        let [case, next] = edges.as_slice() else { return Ok(None) };
        if case.1 >= part.0 || next.0 != test.1 + 1 || visited.contains(case)
            || stops.contains(case) || visited.contains(next)
        {
            return Ok(None);
        }
        targets.push(*case);
        if env.insns.get(next.1 as usize).map(|i| i.name) != Some("ifstricteq") {
            // ASC emits a jump-only default dispatch to a label among
            // the cases. Use its destination for ordering and fallthrough,
            // otherwise the trampoline competes with the case for its body.
            let mut default = *next;
            if next.0 == next.1 && env.insns.get(next.0 as usize).is_some_and(|i| i.is_jump())
                && env.g.parts[env.g.index_of(*next)].refs.len() == 1
            {
                if let [target] = next_parts(env.g, *next).as_slice() {
                    if target.1 < part.0 && !visited.contains(target) && !stops.contains(target) {
                        default = *target;
                    }
                }
            }
            targets.insert(0, default);
            break;
        }
        if env.g.parts[env.g.index_of(*next)].refs.len() != 1 || stops.contains(next) {
            return Ok(None);
        }
        let code = &env.insns[next.0 as usize..=next.1 as usize];
        let start = code.iter().take_while(|i| matches!(i.name, "debugline" | "debugfile")).count();
        if !simple_predicate(&code[start..]) || local_read(&code[start + 1]) != Some(reg) {
            return Ok(None);
        }
        let mut eval = stack.clone_stack();
        eval.clear();
        let out = Rc::new(RefCell::new(Vec::new()));
        eval.set_connected_output(0, Rc::clone(&out));
        let pos = next.0 as usize + start;
        to_source_output(env.ctx, &mut eval, &out, env.insns, pos, pos,
            &mut vec![false; env.insns.len()])?;
        if !out.borrow().is_empty() || eval.len() != 1 {
            return Ok(None);
        }
        values.push(eval.pop());
        predicates.push(*next);
        test = *next;
    }
    if predicates.is_empty() {
        return Ok(None);
    }
    let Some(selector) = take_single_use_switch_local(
        env.insns, current, reg, values.len(), test.1 as usize,
    ) else { return Ok(None) };
    Ok(Some((selector, values, targets, predicates)))
}

#[allow(clippy::too_many_arguments)]
fn make_lookup_switch(
    env: &mut GraphEnv,
    visited: &mut HashSet<PKey>,
    stack: &mut Stack,
    current_output: &Output,
    all_parts: &[PKey],
    loops: &mut Vec<LoopData>,
    throw_states: &mut [ThrowState],
    part: PKey,
    targets: &[PKey],
    stop_part: &[PKey],
    stop_part_kind: &[StopPartKind],
    switched_object: It,
    explicit_values: Option<Vec<It>>,
    path: &str,
    recursion_level: usize,
) -> Result<(It, Option<PKey>), String> {
    let Some(&default_part) = targets.first() else {
        return Err(format!("lookupswitch at {:?} has no default target", part));
    };
    let mut case_values = explicit_values.unwrap_or_else(|| {
        (0..targets.len().saturating_sub(1))
            .map(|value| item::mk(K::Int(value as i32), None, None, item::prec::PRIMARY, None))
            .collect()
    });
    let mut case_body_parts: Vec<PKey> = targets.iter().skip(1).copied().collect();

    // Match AVM2Graph.handleSwitch's four default placements, preserving
    // source fallthrough when the default target is also a case body.
    let mut has_default = false;
    for index in (0..case_body_parts.len()).rev() {
        if case_body_parts[index] == default_part {
            case_values.insert(
                index + 1,
                item::mk(K::Default, None, None, item::prec::PRIMARY, None),
            );
            case_body_parts.insert(index + 1, default_part);
            has_default = true;
            break;
        }
    }
    if !has_default {
        for index in (0..case_body_parts.len()).rev() {
            if leads_to(
                env.g,
                case_body_parts[index],
                default_part,
                loops,
                throw_states,
                false,
            ) {
                case_values.insert(
                    index + 1,
                    item::mk(K::Default, None, None, item::prec::PRIMARY, None),
                );
                case_body_parts.insert(index + 1, default_part);
                has_default = true;
                break;
            }
        }
    }
    if !has_default {
        for index in 0..case_body_parts.len() {
            if leads_to(
                env.g,
                default_part,
                case_body_parts[index],
                loops,
                throw_states,
                false,
            ) {
                case_values.insert(
                    index,
                    item::mk(K::Default, None, None, item::prec::PRIMARY, None),
                );
                case_body_parts.insert(index, default_part);
                has_default = true;
                break;
            }
        }
    }
    if !has_default {
        case_values.push(item::mk(K::Default, None, None, item::prec::PRIMARY, None));
        case_body_parts.push(default_part);
    }

    let mut case_bodies = Vec::new();
    for body in &case_body_parts {
        if !case_bodies.contains(body) {
            case_bodies.push(*body);
        }
    }
    let break_part = switch_join(env.g, &case_bodies, loops, throw_states, env.insns.len());
    let switch_loop_id = loops
        .iter()
        .map(|loop_| loop_.id)
        .max()
        .map_or(0, |id| id + 1);
    let switch_loop_index = loops.len();
    let parent_loop = loops
        .iter()
        .enumerate()
        .filter(|(_, loop_)| loop_.phase == 1)
        .map(|(index, _)| index)
        .last();
    loops.push(LoopData {
        id: switch_loop_id,
        continue_part: None,
        break_part,
        pre_continue: None,
        back_edges: Vec::new(),
        break_candidates: Vec::new(),
        break_candidates_levels: Vec::new(),
        leads_to_mark: 0,
        reachable_mark: 0,
        phase: 1,
        break_candidates_locked: 0,
        stop_parts: Vec::new(),
        loop_body: Vec::new(),
        edges_outside: Vec::new(),
        order_part: Some(part),
        parent_loop,
    });

    // Graph.handleSwitch installs the switch boundary before testing
    // fallthrough, so a path via shared code after the switch never counts.
    order_switch_bodies(&mut case_bodies, |from, to| {
        leads_to(env.g, from, to, loops, throw_states, false)
    });
    let mut values_mapping: Vec<i32> = case_body_parts
        .iter()
        .map(|body| case_bodies.iter().position(|p| p == body).unwrap() as i32)
        .collect();
    let mut case_commands = Vec::with_capacity(case_bodies.len());
    for (index, &body) in case_bodies.iter().enumerate() {
        let will_have_break = case_bodies
            .get(index + 1)
            .is_some_and(|next| !leads_to(env.g, body, *next, loops, throw_states, false));
        let mut branch_stops = stop_part.to_vec();
        let mut branch_stop_kinds = stop_part_kind.to_vec();
        for &other_body in &case_bodies {
            if other_body != body {
                branch_stops.push(other_body);
                branch_stop_kinds.push(StopPartKind::Other);
            }
        }
        if let Some(break_part) = break_part {
            branch_stops.push(break_part);
            branch_stop_kinds.push(StopPartKind::Other);
        }
        let output: Output = Rc::new(RefCell::new(Vec::new()));
        let mut branch_stack = stack.clone_stack();
        print_graph(
            env,
            visited,
            &mut branch_stack,
            all_parts,
            None,
            Some(body),
            branch_stops,
            branch_stop_kinds,
            loops,
            throw_states,
            &output,
            path,
            recursion_level + 1,
        )?;
        if will_have_break
            && output.borrow().last().is_some_and(|last| {
                !matches!(
                    &last.borrow().k,
                    K::Continue { .. }
                        | K::Break { .. }
                        | K::Goto { .. }
                        | K::ReturnValue
                        | K::ReturnVoid
                        | K::Throw
                        | K::ScriptEnd
                )
            })
        {
            output.borrow_mut().push(item::mk(
                K::Break {
                    loop_id: switch_loop_id as i64,
                    is_script_end: false,
                },
                None,
                None,
                item::prec::PRIMARY,
                None,
            ));
        }
        branch_stack.finish_block(&output, true);
        let commands = output.borrow().clone();
        case_commands.push(commands);
    }
    // Consecutive empty case bodies collapse to one switch break.
    for index in 0..case_commands.len() {
        if case_commands[index].len() == 1
            && matches!(&case_commands[index][0].borrow().k, K::Break { loop_id, .. } if *loop_id == switch_loop_id as i64)
        {
            let mut next = index + 1;
            while next < case_commands.len()
                && case_commands[next].len() == 1
                && matches!(&case_commands[next][0].borrow().k, K::Break { loop_id, .. } if *loop_id == switch_loop_id as i64)
            {
                case_commands[next - 1].clear();
                next += 1;
            }
        }
    }

    loops[switch_loop_index].phase = 2;
    let switch_cases: Vec<PKey> = values_mapping
        .iter()
        .filter_map(|index| case_bodies.get(*index as usize).copied())
        .collect();
    env.switch_cases.push(switch_cases);
    if let Some(break_part) = break_part {
        env.switch_breaks.push(break_part);
    }

    let mut switched_object = switched_object;
    if let Some((register, expected_reads)) = fold_lookup_selector_with_static_consts(
        &mut switched_object,
        &mut case_values,
        &mut values_mapping,
        Some((env.ctx.abc, &env.ctx.names)),
        &env.ctx.external_static_const_traits,
    ) {
        if let Some(assigned_value) = take_single_use_switch_local(
            env.insns,
            current_output,
            register,
            expected_reads,
            part.1 as usize,
        ) {
            switched_object = assigned_value;
        }
    }
    let item = item::mk(
        K::Switch {
            loop_id: switch_loop_id as i32,
            switched_object: Some(switched_object),
            case_values,
            case_commands,
            values_mapping,
            additional_default_position: -1,
            label_used: false,
        },
        Some(part.1 as usize),
        Some(part.1 as usize),
        item::prec::PRIMARY,
        None,
    );
    Ok((item, break_part))
}

/// Graph.getMostCommonPart / PartCommon.compareTo. A return or throw in
/// one case must not prevent the remaining arms from sharing an exit.
/// The caller already collapsed case labels with the same destination.
fn switch_join(
    g: &PartGraph,
    bodies: &[PKey],
    loops: &[LoopData],
    states: &[ThrowState],
    code_len: usize,
) -> Option<PKey> {
    let continues: HashSet<_> = loops.iter().filter(|l| l.phase == 1)
        .flat_map(|l| [l.continue_part, l.pre_continue]).flatten().collect();
    let mut counts = HashMap::<PKey, usize>::new();
    let mut order = Vec::new();
    for &body in bodies {
        let reachable = get_reachable_parts(g, body, loops, states, code_len);
        for p in std::iter::once(body).chain(reachable.into_iter().filter(|&p| p != body)) {
            if continues.contains(&p) {
                continue;
            }
            let count = counts.entry(p).or_default();
            if *count == 0 {
                order.push(p);
            }
            *count += 1;
        }
    }
    // Prefer a true join reached on every non-continue path.
    'candidate: for &join in &order {
        if counts[&join] != bodies.len() {
            continue;
        }
        let mut pending = bodies.to_vec();
        let mut seen = HashSet::new();
        while let Some(p) = pending.pop() {
            if p == join || continues.contains(&p) || !seen.insert(p) {
                continue;
            }
            for next in next_parts(g, p) {
                if next != join && !continues.contains(&next) && !seen.contains(&next) {
                    if !leads_to(g, next, join, loops, states, false) {
                        continue 'candidate;
                    }
                    pending.push(next);
                }
            }
        }
        return Some(join);
    }
    order.into_iter().filter(|p| counts[p] > 1).min_by_key(|&p| {
        (std::cmp::Reverse(counts[&p]), g.parts[g.index_of(p)].closed_time, p.0)
    })
}

/// `getCommonPart` (Graph.java orig 729).
fn get_common_part(
    g: &PartGraph,
    parts: &[PKey],
    loops: &[LoopData],
    throw_states: &[ThrowState],
    code_len: usize,
) -> Option<PKey> {
    if parts.is_empty() {
        return None;
    }
    let mut loop_continues: Vec<PKey> = Vec::new();
    let mut loop_breaks: Vec<PKey> = Vec::new();
    for l in loops {
        if l.phase == 1 {
            if let Some(c) = l.continue_part {
                loop_continues.push(c);
            }
            if let Some(pc) = l.pre_continue {
                loop_continues.push(pc);
            }
            if let Some(b) = l.break_part {
                loop_breaks.push(b);
            }
        }
    }
    for &p in parts {
        if loop_continues.contains(&p) {
            break;
        }
        if loop_breaks.contains(&p) {
            break;
        }
        let mut common = true;
        for &q in parts {
            if q == p {
                continue;
            }
            if !leads_to(g, q, p, loops, throw_states, false) {
                common = false;
                break;
            }
        }
        if common {
            return Some(p);
        }
    }

    // Graph.java 769-794: preserve getReachableParts' LinkedHashSet order,
    // then choose the first part reachable from every branch.
    let mut reachable: Vec<Vec<PKey>> = Vec::with_capacity(parts.len());
    for &part in parts {
        let mut from_part = get_reachable_parts(g, part, loops, throw_states, code_len);
        if !from_part.contains(&part) {
            from_part.push(part);
        }
        reachable.push(from_part);
    }
    let Some(first) = reachable.first() else {
        return None;
    };
    'candidate: for &candidate in first {
        if loop_continues.contains(&candidate) || loop_breaks.contains(&candidate) {
            continue;
        }
        for other in reachable.iter().skip(1) {
            if !other.contains(&candidate) {
                continue 'candidate;
            }
        }
        return Some(candidate);
    }
    None
}

/// `Graph.getReachableParts` (Graph.java orig 584-700).
fn get_reachable_parts(
    g: &PartGraph,
    start: PKey,
    loops: &[LoopData],
    throw_states: &[ThrowState],
    code_len: usize,
) -> Vec<PKey> {
    // Each Java GraphPartQueue is drained before its parent queue resumes.
    // This stack of ordered queues preserves the LinkedHashSet traversal order.
    let mut result: Vec<PKey> = Vec::new();
    let mut discovered = HashSet::new();
    let mut pending: Vec<(VecDeque<PKey>, Option<PKey>)> = vec![(VecDeque::from([start]), None)];

    while !pending.is_empty() {
        let next = pending.last_mut().and_then(|(queue, _)| queue.pop_front());
        if let Some(part) = next {
            // Java resets reachableMark before scanning loops, then a
            // non-active continue marks its loop for the remainder of the scan.
            let mut current_loop = None;
            let mut stop_at_loop_boundary = false;
            for loop_ in loops {
                if loop_.phase == 1
                    && (loop_.continue_part == Some(part)
                        || loop_.break_part == Some(part)
                        || loop_.pre_continue == Some(part))
                {
                    stop_at_loop_boundary = true;
                    break;
                }
                if loop_.continue_part == Some(part) {
                    current_loop = Some(loop_.id);
                }
            }
            if stop_at_loop_boundary {
                continue;
            }

            // Reaching a non-active loop continue defers its break part until
            // every successor of this queue has been visited.
            let deferred_break = current_loop.iter().find_map(|id| {
                loops
                    .iter()
                    .find(|loop_| loop_.id == *id)
                    .and_then(|loop_| loop_.break_part)
            });

            let mut children = VecDeque::new();
            for state in throw_states {
                if state.state != 1 && state.throwing_parts.contains(&part)
                    && discovered.insert(state.target_part)
                {
                    children.push_back(state.target_part);
                }
            }
            let part_index = g.index_of(part);
            for &next_index in &g.parts[part_index].nexts {
                let next_part = part_key(&g.parts[next_index]);
                if next_part.0 >= code_len as i64 {
                    continue;
                }
                let boundary = loops.iter().any(|loop_| {
                    let active = loop_.phase == 1 || (Some(loop_.id) == current_loop);
                    active
                        && (loop_.continue_part == Some(next_part)
                            || loop_.break_part == Some(next_part)
                            || loop_.pre_continue == Some(next_part))
                });
                if !boundary && discovered.insert(next_part) {
                    children.push_back(next_part);
                }
            }
            result.extend(children.iter().copied());
            if !children.is_empty() || deferred_break.is_some() {
                pending.push((children, deferred_break));
            }
            continue;
        }

        let (_, deferred_break) = pending.pop().expect("pending queue exists");
        if let Some(break_part) = deferred_break {
            if discovered.insert(break_part) {
                result.push(break_part);
                // Graph.getReachableParts continues walking from the loop
                // exit on the same stack frame before resuming its parent.
                pending.push((VecDeque::from([break_part]), None));
            }
        }
    }
    result
}

/// `isEmpty(List)` (Graph.java orig 3153): only a single MarkItem counts as
/// empty; our Mark is K::Comment in that slot.
fn is_empty_items(list: &[It]) -> bool {
    if list.is_empty() {
        return true;
    }
    if list.len() == 1 && matches!(&list[0].borrow().k, K::Comment) {
        return true;
    }
    false
}

/// `processIfs` (Graph.java orig 2930), for the graph item forms modeled by
/// this crate. It is deliberately disabled on pass one, matching
/// `Graph.doNotProcessIfs`.
fn process_ifs(list: &mut Vec<It>, enabled: bool) {
    if !enabled {
        return;
    }

    let mut i = 0;
    while i < list.len() {
        let item = list[i].clone();
        match &mut item.borrow_mut().k {
            K::If {
                on_true, on_false, ..
            } => {
                process_ifs(on_true, enabled);
                process_ifs(on_false, enabled);
            }
            K::Block { subs } => {
                for sub in subs {
                    process_ifs(sub, enabled);
                }
            }
            K::UniversalLoop {
                loop_id, commands, ..
            }
            | K::While {
                loop_id, commands, ..
            }
            | K::DoWhile {
                loop_id, commands, ..
            }
            | K::For {
                loop_id, commands, ..
            } => {
                process_ifs(commands, enabled);
                check_continue_at_the_end(commands, *loop_id as u64);
            }
            K::ForEachIn {
                loop_id, commands, ..
            }
            | K::ForIn {
                loop_id, commands, ..
            } => {
                process_ifs(commands, enabled);
                check_continue_at_the_end(commands, *loop_id as u64);
            }
            K::Switch { case_commands, .. } => {
                for commands in case_commands {
                    process_ifs(commands, enabled);
                }
            }
            K::Try {
                try_commands,
                catch_commands,
                finally_commands,
                ..
            } => {
                process_ifs(try_commands, enabled);
                for commands in catch_commands {
                    process_ifs(commands, enabled);
                }
                process_ifs(finally_commands, enabled);
            }
            _ => {}
        }

        let (_expression, mut on_true, mut on_false) = match &item.borrow().k {
            K::If {
                expression,
                on_true,
                on_false,
                ..
            } => (expression.clone(), on_true.clone(), on_false.clone()),
            _ => {
                i += 1;
                continue;
            }
        };

        // Equal continues at both branch tails become one parent-level
        // continue, as in FFDec's first processIfs rule.
        if let (Some(t), Some(f)) = (on_true.last(), on_false.last()) {
            if let (Some(tid), Some(fid)) = (continue_id(t), continue_id(f)) {
                if tid == fid {
                    on_true.pop();
                    let moved = on_false.pop().expect("checked false tail");
                    set_if_branches(&item, on_true, on_false);
                    list.insert(i + 1, moved);
                }
            }
        }

        let (expression, mut on_true, mut on_false) = match &item.borrow().k {
            K::If {
                expression,
                on_true,
                on_false,
                ..
            } => (expression.clone(), on_true.clone(), on_false.clone()),
            _ => unreachable!("item was checked as If"),
        };

        // Duplicate branch/parent continues are emitted only once.
        if i + 1 < list.len() {
            if let Some(next_id) = continue_id(&list[i + 1]) {
                if on_false.is_empty() && on_true.last().and_then(continue_id) == Some(next_id) {
                    on_true.pop();
                    set_if_branches(&item, on_true.clone(), on_false.clone());
                }
            }
        }

        // If one arm exits, move the other arm's continue after the if.
        if !on_true.is_empty()
            && !on_false.is_empty()
            && is_exit_or_break(on_false.last().expect("nonempty false branch"))
            && on_true.last().and_then(continue_id).is_some()
        {
            let moved = on_true.pop().expect("checked true tail");
            set_if_branches(&item, on_true.clone(), on_false.clone());
            list.insert(i + 1, moved);
        }

        // An exiting true arm makes the false arm unconditional afterwards.
        if !on_true.is_empty()
            && !on_false.is_empty()
            && is_exit_continue_or_break(on_true.last().expect("nonempty true branch"))
        {
            list.splice(i + 1..i + 1, on_false.iter().cloned());
            on_false.clear();
            set_if_branches(&item, on_true.clone(), on_false.clone());
        }

        // Prefer terminal control flow in the true arm and invert the test.
        if let Some(false_tail) = on_false.last() {
            if is_exit_continue_or_break(false_tail)
                && !on_true.last().is_some_and(is_exit_continue_or_break)
            {
                let old_true = on_true.clone();
                let new_true = on_false.clone();
                set_if_expression(&item, invert_item(&expression));
                set_if_branches(&item, new_true, Vec::new());
                list.splice(i + 1..i + 1, old_true);
            }
        }

        // Invert `if (x) { continue; } break;` into `if (!x) break;` followed
        // by the original true body.
        if i + 1 < list.len()
            && is_break(&list[i + 1])
            && on_false.is_empty()
            && on_true.last().and_then(continue_id).is_some()
        {
            let old_true = on_true.clone();
            let break_item = list.remove(i + 1);
            list.splice(i + 2..i + 2, old_true);
            set_if_expression(&item, invert_item(&expression));
            set_if_branches(&item, vec![break_item], Vec::new());
        }

        // A loop or switch tail break with a continue-only true arm is moved
        // after that arm so the condition can be inverted cleanly.
        if i + 1 < list.len()
            && is_exit_or_break(list.last().expect("nonempty list"))
            && on_false.is_empty()
            && on_true.last().and_then(continue_id).is_some()
        {
            let old_true = on_true.clone();
            let following: Vec<It> = list.drain(i + 1..).collect();
            list.extend(old_true.iter().cloned());
            set_if_expression(&item, invert_item(&expression));
            set_if_branches(&item, following, Vec::new());
        }

        // Remove a branch-local break/continue duplicated by the next item.
        if i + 1 < list.len() && on_false.is_empty() && !on_true.is_empty() {
            let branch_tail = on_true.last().expect("nonempty true branch");
            let next = &list[i + 1];
            let duplicate_continue =
                continue_id(branch_tail).is_some() && continue_id(branch_tail) == continue_id(next);
            let duplicate_break =
                break_id(branch_tail).is_some() && break_id(branch_tail) == break_id(next);
            if duplicate_continue || duplicate_break {
                on_true.pop();
                set_if_branches(&item, on_true, on_false);
            }
        }
        i += 1;
    }
}

fn continue_id(item: &It) -> Option<i64> {
    match &item.borrow().k {
        K::Continue { loop_id } => Some(*loop_id),
        _ => None,
    }
}

fn break_id(item: &It) -> Option<i64> {
    match &item.borrow().k {
        K::Break { loop_id, .. } => Some(*loop_id),
        _ => None,
    }
}

fn is_break(item: &It) -> bool {
    matches!(&item.borrow().k, K::Break { .. })
}

fn is_exit_or_break(item: &It) -> bool {
    matches!(
        &item.borrow().k,
        K::ScriptEnd | K::ReturnValue | K::ReturnVoid | K::Throw | K::Break { .. }
    )
}

fn is_exit_continue_or_break(item: &It) -> bool {
    is_exit_or_break(item) || matches!(&item.borrow().k, K::Continue { .. })
}

fn set_if_branches(item: &It, on_true: Vec<It>, on_false: Vec<It>) {
    if let K::If {
        on_true: t,
        on_false: f,
        ..
    } = &mut item.borrow_mut().k
    {
        *t = on_true;
        *f = on_false;
    }
}

fn set_if_expression(item: &It, expression: It) {
    if let K::If { expression: e, .. } = &mut item.borrow_mut().k {
        *e = expression;
    }
}

/// AVM2Graph.processOther (AVM2Graph.java orig 2552): a continue at the end
/// of a loop body is represented by a continue at the tail of a try item.
fn process_other(list: &mut [It], last_loop_id: u64) {
    if list.is_empty() {
        return;
    }
    let mut pos = list.len() - 1;
    if let K::Continue { loop_id } = list[pos].borrow().k {
        if loop_id != last_loop_id as i64 {
            return;
        }
        if pos == 0 {
            return;
        }
        pos -= 1;
    }
    if let K::Try {
        try_commands,
        catch_commands,
        finally_commands,
        ..
    } = &mut list[pos].borrow_mut().k
    {
        for commands in catch_commands {
            remove_parent_continue(commands, last_loop_id);
        }
        remove_parent_continue(try_commands, last_loop_id);
        remove_parent_continue(finally_commands, last_loop_id);
    }
}

fn remove_parent_continue(commands: &mut Vec<It>, loop_id: u64) {
    if commands.last().and_then(continue_id) == Some(loop_id as i64) {
        commands.pop();
    }
}

/// Graph.propagateBreaks (Graph.java orig 1582), for loop forms currently
/// synthesized by this port. Switch-specific break propagation runs when
/// SwitchItem nodes exist; loop propagation is still partial.
fn propagate_breaks(list: &mut Vec<It>) {
    let mut i = 0;
    while i < list.len() {
        let item = list[i].clone();
        process_nested_lists(&item, &mut |sub| propagate_breaks(sub));

        let for_parts = match &item.borrow().k {
            K::For {
                loop_id,
                first_commands,
                expression,
                final_commands,
                commands,
            } => Some((
                *loop_id,
                first_commands.clone(),
                expression.clone(),
                final_commands.clone(),
                commands.clone(),
            )),
            _ => None,
        }
        .filter(|(loop_id, ..)| !contains_continue_for(&item, *loop_id as i64));
        if let Some((loop_id, first, expression, final_commands, mut commands)) = for_parts {
            commands.extend(final_commands);
            let condition = expression.unwrap_or_else(|| plain_true());
            let (src, ls) = {
                let b = item.borrow();
                (b.src, b.ls)
            };
            list[i] = item::mk(
                K::While {
                    loop_id,
                    expression: vec![condition],
                    commands,
                },
                src,
                ls,
                item::prec::PRIMARY,
                None,
            );
            if !first.is_empty() {
                list.splice(i..i, first.iter().cloned());
                i += first.len();
            }
        }

        if let K::Switch {
            loop_id,
            case_commands,
            ..
        } = &mut item.borrow_mut().k
        {
            if let Some(last_case) = case_commands.last_mut() {
                if last_case.last().and_then(break_id) == Some(*loop_id as i64) {
                    last_case.pop();
                }
            }
        }
        i += 1;
    }
}

fn contains_continue_for(item: &It, loop_id: i64) -> bool {
    let mut pending = vec![item.clone()];
    let mut seen = HashSet::new();
    while let Some(current) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&current) as usize) {
            continue;
        }
        if continue_id(&current) == Some(loop_id) {
            return true;
        }
        pending.extend(super::behav::sub_items(&current));
    }
    false
}

fn plain_true() -> It {
    item::mk(K::True, None, None, item::prec::PRIMARY, None)
}

/// Graph.processSwitches (Graph.java orig 1952), limited to switch nodes
/// already present in the item tree. The graph walker still reports
/// unsupported fan-out before it can synthesize a new switch.
fn process_switches(list: &mut Vec<It>, last_loop_id: u64) {
    let mut i = 0;
    while i < list.len() {
        let item = list[i].clone();
        if let K::If {
            on_true, on_false, ..
        } = &mut item.borrow_mut().k
        {
            process_switches(on_true, last_loop_id);
            process_switches(on_false, last_loop_id);
            i += 1;
            continue;
        }
        if let K::Switch { case_commands, .. } = &mut item.borrow_mut().k {
            for commands in case_commands {
                process_switches(commands, last_loop_id);
            }
        }

        let switch_data = match &item.borrow().k {
            K::Switch {
                loop_id,
                case_values,
                case_commands,
                values_mapping,
                ..
            } => Some((
                *loop_id as i64,
                case_values.clone(),
                case_commands.clone(),
                values_mapping.clone(),
            )),
            _ => None,
        };
        let Some((switch_loop_id, case_values, mut case_commands, values_mapping)) = switch_data
        else {
            i += 1;
            continue;
        };

        let mut break_count = 0;
        for case in &case_commands {
            for command in case {
                break_count += count_breaks_for(command, switch_loop_id);
            }
        }
        if break_count > 2 {
            i += 1;
            continue;
        }
        if let Some(last_case) = case_commands.last() {
            if last_case.is_empty() && break_count > 0 {
                i += 1;
                continue;
            }
            if break_count > 0
                && last_case
                    .last()
                    .is_some_and(|last| continue_id(last).is_none() && !item::is_exit(last))
            {
                i += 1;
                continue;
            }
        }

        let mut break_case_index = None;
        for (case_index, commands) in case_commands.iter().enumerate() {
            if commands.len() == 1 && break_id(&commands[0]) == Some(switch_loop_id) {
                break_case_index = Some(case_index);
                break;
            }
            if case_index + 1 == case_commands.len() {
                if commands.is_empty()
                    || commands.last().is_some_and(|last| {
                        continue_id(last).is_none()
                            && !item::is_exit(last)
                            && break_id(last).is_none()
                    })
                {
                    break_case_index = Some(case_index);
                    break;
                }
            }
        }

        if break_count == 2 {
            let Some(break_case) = break_case_index else {
                i += 1;
                continue;
            };
            if break_case == 0
                || case_commands[break_case - 1].last().and_then(break_id) != Some(switch_loop_id)
            {
                i += 1;
                continue;
            }
            case_commands[break_case - 1].pop();
        }

        let has_continues = case_commands
            .iter()
            .any(|commands| commands.last().and_then(continue_id) == Some(last_loop_id as i64));
        if has_continues {
            for commands in &mut case_commands {
                if commands.last().and_then(continue_id) == Some(last_loop_id as i64) {
                    commands.pop();
                    commands.push(item::mk(
                        K::Break {
                            loop_id: switch_loop_id,
                            is_script_end: false,
                        },
                        None,
                        None,
                        item::prec::PRIMARY,
                        None,
                    ));
                }
            }
        }

        if has_continues && break_case_index.is_some() && i + 1 < list.len() {
            let continue_on_end = list.last().and_then(continue_id).is_some();
            let end = if continue_on_end {
                list.len() - 1
            } else {
                list.len()
            };
            let to_add: Vec<It> = list.drain(i + 1..end).collect();
            let target = &mut case_commands[break_case_index.expect("checked index")];
            if target.last().and_then(break_id) == Some(switch_loop_id) {
                target.pop();
            }
            let needs_break = to_add.is_empty()
                || to_add
                    .last()
                    .is_some_and(|last| !item::is_exit(last) && break_id(last).is_none());
            target.extend(to_add);
            if needs_break {
                target.push(item::mk(
                    K::Break {
                        loop_id: switch_loop_id,
                        is_script_end: false,
                    },
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                ));
            }
        }

        if let K::Switch {
            case_values: target_values,
            case_commands: target_commands,
            values_mapping: target_mapping,
            ..
        } = &mut item.borrow_mut().k
        {
            *target_commands = case_commands;
            *target_values = case_values;
            *target_mapping = values_mapping;
            remove_trailing_switch_break(
                target_commands,
                switch_loop_id,
                target_values,
                target_mapping,
            );
        }
        i += 1;
    }
}

fn count_breaks_for(item: &It, loop_id: i64) -> usize {
    let mut count = 0;
    let mut pending = vec![item.clone()];
    let mut seen = HashSet::new();
    while let Some(it) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&it) as usize) {
            continue;
        }
        if break_id(&it) == Some(loop_id) {
            count += 1;
        }
        pending.extend(super::behav::sub_items(&it));
    }
    count
}

fn remove_trailing_switch_break(
    case_commands: &mut Vec<Vec<It>>,
    loop_id: i64,
    case_values: &mut Vec<It>,
    values_mapping: &mut Vec<i32>,
) {
    // Graph.fixSwitchEnd (Graph.java orig 6008).
    for j in 0..case_values.len() {
        if !matches!(case_values[j].borrow().k, K::Default) {
            continue;
        }
        let Some(&mapping) = values_mapping.get(j) else {
            continue;
        };
        let mapping = mapping as usize;
        let Some(commands) = case_commands.get(mapping) else {
            continue;
        };
        if commands.len() == 1 && break_id(&commands[0]) == Some(loop_id) {
            case_values.remove(j);
            values_mapping.remove(j);

            let has_other = values_mapping
                .iter()
                .any(|mapped| *mapped == mapping as i32);
            if !has_other {
                case_commands.remove(mapping);
                for mapped in values_mapping.iter_mut() {
                    if *mapped > mapping as i32 {
                        *mapped -= 1;
                    }
                }

                if j > 0 {
                    if let Some(&previous_mapping) = values_mapping.get(j - 1) {
                        let previous_mapping = previous_mapping as usize;
                        let previous_last = case_commands
                            .get(previous_mapping)
                            .and_then(|commands| commands.last());
                        let needs_break = previous_last.is_none_or(|last| {
                            !item::is_exit(last)
                                && !matches!(last.borrow().k, K::Break { .. } | K::Continue { .. })
                        });
                        if needs_break {
                            case_commands[previous_mapping].push(item::mk(
                                K::Break {
                                    loop_id,
                                    is_script_end: false,
                                },
                                None,
                                None,
                                item::prec::PRIMARY,
                                None,
                            ));
                        }
                    }
                }
            }
            break;
        }
    }

    // Drop a final empty default body when it has no other case labels.
    if let Some(last_index) = case_commands.len().checked_sub(1) {
        if case_commands[last_index].is_empty() {
            let default_index = values_mapping
                .iter()
                .enumerate()
                .find_map(|(index, mapped)| {
                    (*mapped == last_index as i32
                        && matches!(case_values.get(index)?.borrow().k, K::Default))
                    .then_some(index)
                });
            if let Some(default_index) = default_index {
                case_values.remove(default_index);
                values_mapping.remove(default_index);
                let mapped_count = values_mapping
                    .iter()
                    .filter(|mapped| **mapped == last_index as i32)
                    .count();
                if mapped_count == 0 {
                    case_commands.pop();
                }
            }
        }
    }

    // Graph.fixSwitchEnd removes a trailing break from the final section.
    if let Some(last) = case_commands.last_mut() {
        if last.last().and_then(break_id) == Some(loop_id) {
            last.pop();
        }
    }
}

/// Graph.eliminateRedundantLabeledBreaks calls `fixSwitchEnd` for every switch
/// at the top-level final process, including switches whose trailing empty
/// default caused `processSwitches` to skip them.
fn fix_switch_ends_recursive(items: &mut Vec<It>) {
    for item in items.iter() {
        process_nested_lists(item, &mut |nested| fix_switch_ends_recursive(nested));
        if let K::Switch {
            loop_id,
            case_values,
            case_commands,
            values_mapping,
            ..
        } = &mut item.borrow_mut().k
        {
            remove_trailing_switch_break(
                case_commands,
                *loop_id as i64,
                case_values,
                values_mapping,
            );
        }
    }
}

/// Graph.processScriptEnd (Graph.java orig 2901).
fn process_script_end(list: &mut Vec<It>) {
    loop {
        if list
            .last()
            .is_some_and(|item| matches!(item.borrow().k, K::ScriptEnd))
        {
            list.pop();
            continue;
        }
        break;
    }
    if let Some(last) = list.last() {
        let last = last.clone();
        match &mut last.borrow_mut().k {
            K::Block { subs } => {
                for sub in subs {
                    process_script_end(sub);
                }
            }
            K::If {
                on_true, on_false, ..
            } => {
                process_script_end(on_true);
                process_script_end(on_false);
            }
            K::Try {
                try_commands,
                catch_commands,
                finally_commands,
                ..
            } => {
                process_script_end(try_commands);
                for sub in catch_commands {
                    process_script_end(sub);
                }
                process_script_end(finally_commands);
            }
            // FFDec deliberately stops at loop and switch items.
            _ => {}
        };
    }
}

fn collect_gotos(items: &[It]) -> Vec<It> {
    let mut gotos = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = items.to_vec();
    while let Some(item) = pending.pop() {
        let ptr = Rc::as_ptr(&item) as usize;
        if !seen.insert(ptr) {
            continue;
        }
        if matches!(item.borrow().k, K::Goto { .. }) {
            gotos.push(item.clone());
        }
        pending.extend(super::behav::sub_items(&item));
    }
    gotos
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NestedListSlot {
    IfTrue,
    IfFalse,
    Block(usize),
    WhileExpression,
    WhileCommands,
    DoWhileCommands,
    DoWhileExpression,
    ForFirst,
    ForExpression,
    ForFinal,
    ForCommands,
    ForeachCommands,
    SwitchCase(usize),
    TryCommands,
    TryCatch(usize),
    TryFinally,
    GotoTargets,
    WithItems,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ListHandle {
    anchor: Option<usize>,
    slot: Option<NestedListSlot>,
}

fn nested_list_handles(item: &It) -> Vec<(NestedListSlot, Vec<It>)> {
    let b = item.borrow();
    match &b.k {
        K::If {
            on_true, on_false, ..
        } => vec![
            (NestedListSlot::IfTrue, on_true.clone()),
            (NestedListSlot::IfFalse, on_false.clone()),
        ],
        K::Block { subs } => subs
            .iter()
            .enumerate()
            .map(|(i, sub)| (NestedListSlot::Block(i), sub.clone()))
            .collect(),
        K::While {
            expression,
            commands,
            ..
        }
        | K::UniversalLoop {
            expression,
            commands,
            ..
        } => vec![
            (NestedListSlot::WhileExpression, expression.clone()),
            (NestedListSlot::WhileCommands, commands.clone()),
        ],
        K::DoWhile {
            commands,
            expression,
            ..
        } => vec![
            (NestedListSlot::DoWhileCommands, commands.clone()),
            (NestedListSlot::DoWhileExpression, expression.clone()),
        ],
        K::For {
            first_commands,
            expression,
            final_commands,
            commands,
            ..
        } => vec![
            (NestedListSlot::ForFirst, first_commands.clone()),
            (
                NestedListSlot::ForExpression,
                expression.clone().into_iter().collect(),
            ),
            (NestedListSlot::ForFinal, final_commands.clone()),
            (NestedListSlot::ForCommands, commands.clone()),
        ],
        K::ForEachIn { commands, .. } | K::ForIn { commands, .. } => {
            vec![(NestedListSlot::ForeachCommands, commands.clone())]
        }
        K::Switch { case_commands, .. } => case_commands
            .iter()
            .enumerate()
            .map(|(i, sub)| (NestedListSlot::SwitchCase(i), sub.clone()))
            .collect(),
        K::Try {
            try_commands,
            catch_commands,
            finally_commands,
            ..
        } => {
            let mut out = vec![(NestedListSlot::TryCommands, try_commands.clone())];
            out.extend(
                catch_commands
                    .iter()
                    .enumerate()
                    .map(|(i, sub)| (NestedListSlot::TryCatch(i), sub.clone())),
            );
            out.push((NestedListSlot::TryFinally, finally_commands.clone()));
            out
        }
        K::Goto {
            target_commands, ..
        } => {
            vec![(NestedListSlot::GotoTargets, target_commands.clone())]
        }
        K::With { items, .. } => vec![(NestedListSlot::WithItems, items.clone())],
        _ => Vec::new(),
    }
}

fn collect_list_handles(list: &[It], handle: ListHandle, out: &mut Vec<ListHandle>) {
    for item in list {
        let anchor = Rc::as_ptr(item) as usize;
        for (slot, sub) in nested_list_handles(item) {
            collect_list_handles(
                &sub,
                ListHandle {
                    anchor: Some(anchor),
                    slot: Some(slot),
                },
                out,
            );
        }
    }
    out.push(handle);
}

fn find_item(root: &[It], anchor: usize) -> Option<It> {
    let mut pending = root.to_vec();
    let mut seen = HashSet::new();
    while let Some(item) = pending.pop() {
        let ptr = Rc::as_ptr(&item) as usize;
        if ptr == anchor {
            return Some(item);
        }
        if seen.insert(ptr) {
            pending.extend(super::behav::sub_items(&item));
        }
    }
    None
}

fn read_list(root: &[It], handle: ListHandle) -> Option<Vec<It>> {
    let (Some(anchor), Some(slot)) = (handle.anchor, handle.slot) else {
        return Some(root.to_vec());
    };
    let item = find_item(root, anchor)?;
    let lists = nested_list_handles(&item);
    lists
        .into_iter()
        .find_map(|(candidate, commands)| (candidate == slot).then_some(commands))
}

fn replace_list(root: &mut Vec<It>, handle: ListHandle, replacement: Vec<It>) -> bool {
    let (Some(anchor), Some(slot)) = (handle.anchor, handle.slot) else {
        *root = replacement;
        return true;
    };
    let Some(item) = find_item(root, anchor) else {
        return false;
    };
    let mut b = item.borrow_mut();
    match (&mut b.k, slot) {
        (K::If { on_true, .. }, NestedListSlot::IfTrue) => *on_true = replacement,
        (K::If { on_false, .. }, NestedListSlot::IfFalse) => *on_false = replacement,
        (K::Block { subs }, NestedListSlot::Block(i)) => {
            if let Some(sub) = subs.get_mut(i) {
                *sub = replacement;
            } else {
                return false;
            }
        }
        (
            K::While { expression, .. } | K::UniversalLoop { expression, .. },
            NestedListSlot::WhileExpression,
        ) => *expression = replacement,
        (
            K::While { commands, .. } | K::UniversalLoop { commands, .. },
            NestedListSlot::WhileCommands,
        ) => *commands = replacement,
        (K::DoWhile { commands, .. }, NestedListSlot::DoWhileCommands) => *commands = replacement,
        (K::DoWhile { expression, .. }, NestedListSlot::DoWhileExpression) => {
            *expression = replacement
        }
        (K::For { first_commands, .. }, NestedListSlot::ForFirst) => *first_commands = replacement,
        (K::For { expression, .. }, NestedListSlot::ForExpression) => {
            *expression = replacement.into_iter().next();
        }
        (K::For { final_commands, .. }, NestedListSlot::ForFinal) => *final_commands = replacement,
        (K::For { commands, .. }, NestedListSlot::ForCommands) => *commands = replacement,
        (
            K::ForEachIn { commands, .. } | K::ForIn { commands, .. },
            NestedListSlot::ForeachCommands,
        ) => *commands = replacement,
        (K::Switch { case_commands, .. }, NestedListSlot::SwitchCase(i)) => {
            if let Some(sub) = case_commands.get_mut(i) {
                *sub = replacement;
            } else {
                return false;
            }
        }
        (K::Try { try_commands, .. }, NestedListSlot::TryCommands) => *try_commands = replacement,
        (K::Try { catch_commands, .. }, NestedListSlot::TryCatch(i)) => {
            if let Some(sub) = catch_commands.get_mut(i) {
                *sub = replacement;
            } else {
                return false;
            }
        }
        (
            K::Try {
                finally_commands, ..
            },
            NestedListSlot::TryFinally,
        ) => *finally_commands = replacement,
        (
            K::Goto {
                target_commands, ..
            },
            NestedListSlot::GotoTargets,
        ) => *target_commands = replacement,
        (K::With { items, .. }, NestedListSlot::WithItems) => *items = replacement,
        _ => return false,
    }
    true
}

/// Graph.processIfGotos2 (Graph.java orig 2786), using stable item identities
/// plus a child-list slot to preserve the Java list identity semantics.
fn process_if_gotos2(root: &mut Vec<It>) {
    let root_handle = ListHandle {
        anchor: None,
        slot: None,
    };
    let mut ordered_lists = Vec::new();
    collect_list_handles(root, root_handle, &mut ordered_lists);
    let mut processed = Vec::new();
    for current_handle in ordered_lists {
        let mut i = 0;
        loop {
            let Some(current) = read_list(root, current_handle) else {
                break;
            };
            if i >= current.len() {
                break;
            }
            let goto = current[i].clone();
            let Some(name) = goto_name(&goto) else {
                i += 1;
                continue;
            };
            let mut moved = false;
            for &prior_handle in &processed {
                if prior_handle == current_handle {
                    continue;
                }
                let Some(mut prior) = read_list(root, prior_handle) else {
                    continue;
                };
                let Some(label_pos) = prior.iter().position(|candidate| {
                    matches!(&candidate.borrow().k, K::Label { label_name } if *label_name == name)
                }) else {
                    continue;
                };
                if !prior.last().is_some_and(item::is_exit) {
                    continue;
                }
                let mut now = read_list(root, current_handle).unwrap_or_default();
                let count = prior.len().saturating_sub(label_pos);
                for step in 0..count {
                    let command = prior.remove(label_pos);
                    now.insert(i + 1 + step, command);
                }
                let goto_item = now.remove(i);
                prior.insert(label_pos, goto_item);
                replace_list(root, prior_handle, prior);
                replace_list(root, current_handle, now);
                moved = true;
                break;
            }
            if moved {
                i += 1;
            } else {
                i += 1;
            }
        }
        processed.push(current_handle);
    }
}

/// Graph.processIfGotos (Graph.java orig 2834).
fn process_if_gotos(list: &mut Vec<It>, all_gotos: &mut Vec<It>) {
    let mut i = 0;
    while i < list.len() {
        let item = list[i].clone();
        process_nested_lists(&item, &mut |sub| process_if_gotos(sub, all_gotos));

        let (on_true, on_false) = match &item.borrow().k {
            K::If {
                on_true, on_false, ..
            } => (on_true.clone(), on_false.clone()),
            _ => {
                i += 1;
                continue;
            }
        };
        let true_goto = on_true
            .last()
            .filter(|x| matches!(x.borrow().k, K::Goto { .. }));
        let false_goto = on_false
            .last()
            .filter(|x| matches!(x.borrow().k, K::Goto { .. }));
        if !on_true.is_empty()
            && !on_false.is_empty()
            && true_goto.is_some()
            && false_goto.is_some()
        {
            // Both arms terminate at a goto, so statements after the if are
            // unreachable until the common destination is expanded.
            list.truncate(i + 1);
            let true_goto = true_goto.expect("checked true goto").clone();
            let false_goto = false_goto.expect("checked false goto").clone();
            let names = (goto_name(&true_goto), goto_name(&false_goto));
            if names.0.is_some() && names.0 == names.1 {
                let true_targeted = goto_has_target(&true_goto);
                let (merged, removed) = if true_targeted {
                    (true_goto, false_goto)
                } else {
                    (false_goto, true_goto)
                };
                if let K::If {
                    on_true, on_false, ..
                } = &mut item.borrow_mut().k
                {
                    on_true.pop();
                    on_false.pop();
                }
                list.insert(i + 1, merged);
                all_gotos.retain(|g| !Rc::ptr_eq(g, &removed));
            }
        } else if !on_true.is_empty() && on_false.is_empty() && i + 1 < list.len() {
            if let (Some(branch_name), Some(next_name)) =
                (true_goto.and_then(goto_name), goto_name(&list[i + 1]))
            {
                if branch_name == next_name {
                    if let K::If { on_true, .. } = &mut item.borrow_mut().k {
                        on_true.pop();
                    }
                }
            }
        }
        i += 1;
    }
}

fn process_nested_lists(item: &It, f: &mut impl FnMut(&mut Vec<It>)) {
    match &mut item.borrow_mut().k {
        K::If {
            on_true, on_false, ..
        } => {
            f(on_true);
            f(on_false);
        }
        K::Block { subs } => {
            for sub in subs {
                f(sub);
            }
        }
        K::While { commands, .. }
        | K::UniversalLoop { commands, .. }
        | K::DoWhile { commands, .. }
        | K::For { commands, .. }
        | K::ForEachIn { commands, .. }
        | K::ForIn { commands, .. } => f(commands),
        K::Switch { case_commands, .. } => {
            for sub in case_commands {
                f(sub);
            }
        }
        K::Try {
            try_commands,
            catch_commands,
            finally_commands,
            ..
        } => {
            f(try_commands);
            for sub in catch_commands {
                f(sub);
            }
            f(finally_commands);
        }
        _ => {}
    }
}

fn goto_name(item: &It) -> Option<String> {
    match &item.borrow().k {
        K::Goto { label_name, .. } => label_name.clone(),
        _ => None,
    }
}

fn goto_has_target(item: &It) -> bool {
    matches!(&item.borrow().k, K::Goto { target_commands, .. } if !target_commands.is_empty())
}

/// Graph.expandGotos (Graph.java orig 2756).
fn expand_gotos(list: &mut Vec<It>) {
    if let Some(last) = list.last() {
        let target = match &last.borrow().k {
            K::Goto {
                label_name,
                target_commands,
            } if !target_commands.is_empty() => Some((label_name.clone(), target_commands.clone())),
            _ => None,
        };
        if let Some((label_name, target_commands)) = target {
            list.pop();
            if let Some(label_name) = label_name {
                list.push(item::mk(
                    K::Label { label_name },
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                ));
            }
            list.extend(target_commands);
        }
    }
    for item in list.iter() {
        process_nested_lists(item, &mut |sub| expand_gotos(sub));
    }
}

fn contains_unresolved_pop(items: &[It]) -> bool {
    let mut pending = items.to_vec();
    let mut seen = HashSet::new();
    while let Some(item) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&item) as usize) {
            continue;
        }
        if matches!(
            &item.borrow().k,
            K::Pop {
                resolved_value: None,
                ..
            }
        ) {
            return true;
        }
        pending.extend(super::behav::sub_items(&item));
    }
    false
}

/// AVM2Graph enables this pass. It resolves only side-effect-free pushes
/// across side-effect-free exit checks, following Graph.java orig 1262.
fn resolve_pops_after_exit_ifs(list: &mut Vec<It>) {
    let mut i = 0;
    while i < list.len() {
        let item = list[i].clone();
        if item::is_block(&item) {
            process_nested_lists(&item, &mut |sub| resolve_pops_after_exit_ifs(sub));
            i += 1;
            continue;
        }
        if matches!(item.borrow().k, K::Push { .. }) {
            i += 1;
            continue;
        }
        let pops = unresolved_pops(&item);
        if pops.is_empty() {
            i += 1;
            continue;
        }

        let mut push_indices = Vec::new();
        let mut start = i as isize - 1;
        while start >= 0 {
            let prev = &list[start as usize];
            if matches!(prev.borrow().k, K::Push { .. }) {
                push_indices.push(start as usize);
                if push_indices.len() == pops.len() {
                    break;
                }
            } else if !matches!(prev.borrow().k, K::SetTemporary { .. }) && !is_exit_if(prev) {
                break;
            }
            start -= 1;
        }
        if push_indices.len() != pops.len() || !can_move_pushed_values(list, &push_indices, i) {
            i += 1;
            continue;
        }
        let mut sorted_pops = pops;
        sorted_pops.sort_by_key(|pop| match pop.borrow().k {
            K::Pop { order, .. } => order,
            _ => 0,
        });
        for (pop_index, pop) in sorted_pops.iter().enumerate() {
            let push_index = push_indices[push_indices.len() - 1 - pop_index];
            let value = list[push_index].borrow().value.clone();
            if let K::Pop { resolved_value, .. } = &mut pop.borrow_mut().k {
                *resolved_value = value;
            }
        }
        for push_index in push_indices.iter().rev() {
            list.remove(*push_index);
        }
        i = i.saturating_sub(push_indices.len());
    }
}

fn unresolved_pops(item: &It) -> Vec<It> {
    let mut pops = Vec::new();
    let mut pending = vec![item.clone()];
    let mut seen = HashSet::new();
    while let Some(current) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&current) as usize) {
            continue;
        }
        if matches!(
            &current.borrow().k,
            K::Pop {
                resolved_value: None,
                ..
            }
        ) {
            pops.push(current.clone());
        }
        pending.extend(super::behav::sub_items(&current));
    }
    pops
}

fn is_exit_if(item: &It) -> bool {
    let (expression, on_true, on_false) = match &item.borrow().k {
        K::If {
            expression,
            on_true,
            on_false,
            ..
        } => (expression.clone(), on_true.clone(), on_false.clone()),
        _ => return false,
    };
    if super::behav::has_side_effect(&expression) {
        return false;
    }
    let exit = if on_false.is_empty() {
        &on_true
    } else if on_true.is_empty() {
        &on_false
    } else {
        return false;
    };
    exit.last().is_some_and(item::is_exit)
}

fn can_move_pushed_values(list: &[It], push_indices: &[usize], command_index: usize) -> bool {
    for &push_index in push_indices {
        let Some(value) = list[push_index].borrow().value.clone() else {
            return false;
        };
        if super::behav::has_side_effect(&value) {
            return false;
        }
        let mut reads = HashSet::new();
        let mut pending = vec![value];
        let mut seen = HashSet::new();
        while let Some(item) = pending.pop() {
            if !seen.insert(Rc::as_ptr(&item) as usize) {
                continue;
            }
            if !matches!(item.borrow().k, K::SetTemporary { .. }) {
                if let Some(temp) = item::temp_index(&item) {
                    reads.insert(temp);
                }
            }
            pending.extend(super::behav::sub_items(&item));
        }
        for between in list.iter().take(command_index).skip(push_index + 1) {
            if let K::SetTemporary { temp, .. } = between.borrow().k {
                if reads.contains(&temp) {
                    return false;
                }
            }
        }
    }
    true
}

fn promote_push_items_to_commands(list: &mut Vec<It>) {
    for item in list.iter() {
        {
            let mut borrow = item.borrow_mut();
            if let K::Push { as_comment } = &mut borrow.k {
                *as_comment = true;
                borrow.comment = "unpopped".to_string();
            }
        }
        process_nested_lists(item, &mut |sub| promote_push_items_to_commands(sub));
    }
}

/// FFDec turns a compiler temporary into the local register that is assigned
/// from it when that assignment is the next statement. This preserves the
/// single evaluation while avoiding an extra `_temp_N` declaration.
fn promote_set_temporaries_to_locals(list: &mut Vec<It>) {
    let mut index = 0;
    while index < list.len() {
        let statement = list[index].clone();
        let temp_id = match statement.borrow().k {
            K::SetTemporary { temp, .. } => Some(temp),
            _ => None,
        };
        if let (Some(temp), Some(next)) = (temp_id, list.get(index + 1).cloned()) {
            if let Some((assignment, register, ty)) = local_store(&next) {
                let source = assignment
                    .borrow()
                    .value
                    .as_ref()
                    .filter(|value| item::temp_index(value) == Some(temp))
                    .cloned();
                let initializer = statement.borrow().value.clone().or_else(|| {
                    source
                        .as_ref()
                        .and_then(|source| source.borrow().value.clone())
                });
                if source.is_some() {
                    let Some(initializer) = initializer else {
                        process_nested_lists(&statement, &mut |sub| {
                            promote_set_temporaries_to_locals(sub)
                        });
                        index += 1;
                        continue;
                    };
                    assignment.borrow_mut().value = Some(initializer);
                    for later in list.iter().skip(index + 1) {
                        replace_temporary_with_local(later, temp, register, ty.as_ref());
                    }
                    list.remove(index);
                    continue;
                }
            }
        }
        process_nested_lists(&statement, &mut |sub| {
            promote_set_temporaries_to_locals(sub)
        });
        index += 1;
    }
}

fn local_store(statement: &It) -> Option<(It, i32, Option<It>)> {
    let assignment = match &statement.borrow().k {
        K::Declaration {
            assignment,
            show_value: true,
            ..
        } => assignment.clone(),
        K::SetLocal { .. } => statement.clone(),
        _ => return None,
    };
    let borrowed = assignment.borrow();
    let K::SetLocal {
        reg,
        compound_operator: None,
        hide_value: false,
        ty,
        ..
    } = &borrowed.k
    else {
        return None;
    };
    Some((assignment.clone(), *reg, ty.clone()))
}

fn replace_temporary_with_local(root: &It, temp: i32, register: i32, ty: Option<&It>) {
    let mut pending = vec![root.clone()];
    let mut seen = HashSet::new();
    while let Some(current) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&current) as usize) {
            continue;
        }
        pending.extend(super::behav::sub_items(&current));
        let mut borrowed = current.borrow_mut();
        if matches!(
            borrowed.k,
            K::Temporary { temp: found }
                | K::Duplicate { temp: found }
                | K::DuplicateSource { temp: found, .. }
                if found == temp
        ) {
            borrowed.k = K::LocalReg {
                reg: register,
                computed_value: None,
                ty: ty.cloned(),
                computed_result: None,
                is_ct: false,
            };
            borrowed.value = None;
        }
    }
}

fn remove_unread_set_temporaries(list: &mut Vec<It>) {
    let mut read_temps = HashSet::new();
    let mut pending = list.clone();
    let mut seen = HashSet::new();
    while let Some(item) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&item) as usize) {
            continue;
        }
        if !matches!(item.borrow().k, K::SetTemporary { .. }) {
            if let Some(temp) = item::temp_index(&item) {
                read_temps.insert(temp);
            }
        }
        pending.extend(super::behav::sub_items(&item));
    }
    remove_unread_set_temporaries_with_reads(list, &read_temps);
}

fn remove_unread_set_temporaries_with_reads(list: &mut Vec<It>, read_temps: &HashSet<i32>) {
    let mut i = list.len();
    while i > 0 {
        i -= 1;
        let item = list[i].clone();
        let remove = match &item.borrow().k {
            K::SetTemporary { temp, .. } => {
                !read_temps.contains(temp)
                    && item
                        .borrow()
                        .value
                        .as_ref()
                        .is_some_and(|value| !super::behav::has_side_effect(value))
            }
            _ => false,
        };
        if remove {
            list.remove(i);
            continue;
        }
        process_nested_lists(&item, &mut |sub| {
            remove_unread_set_temporaries_with_reads(sub, read_temps)
        });
    }
}

fn handle_set_temporary_declarations(list: &mut Vec<It>) {
    let mut i = 0;
    while i < list.len() {
        let item = list[i].clone();
        let is_top_level_temp = matches!(item.borrow().k, K::SetTemporary { .. });
        if is_top_level_temp {
            if let K::SetTemporary { declaration, .. } = &mut item.borrow_mut().k {
                *declaration = true;
            }
        } else {
            let mut declarations = Vec::new();
            collect_nested_set_temps(&item, true, &mut declarations);
            for (temp, suffix, ref_count) in declarations {
                list.insert(
                    i,
                    item::mk(
                        K::SetTemporary {
                            temp,
                            declaration: true,
                            ref_count,
                            suffix,
                        },
                        None,
                        None,
                        item::prec::ASSIGNMENT,
                        None,
                    ),
                );
                i += 1;
            }
        }
        process_nested_lists(&item, &mut |sub| handle_set_temporary_declarations(sub));
        i += 1;
    }
}

fn collect_nested_set_temps(item: &It, _is_root: bool, out: &mut Vec<(i32, String, i32)>) {
    if item::is_block(item) {
        return;
    }
    if let K::SetTemporary {
        temp,
        suffix,
        ref_count,
        ..
    } = &item.borrow().k
    {
        out.push((*temp, suffix.clone(), *ref_count));
    }
    for child in super::behav::sub_items(item) {
        collect_nested_set_temps(&child, false, out);
    }
}

fn can_be_commaised(list: &[It]) -> bool {
    list.iter().all(|i| {
        !matches!(
            &i.borrow().k,
            K::Block { .. }
                | K::If { .. }
                | K::While { .. }
                | K::DoWhile { .. }
                | K::For { .. }
                | K::UniversalLoop { .. }
                | K::Try { .. }
                | K::Switch { .. }
        )
    })
}

fn comma_or_value(list: &[It]) -> It {
    if list.len() == 1 {
        return push_value(&list[0]);
    }
    let mut cmds: Vec<It> = list.to_vec();
    let last = cmds.len() - 1;
    cmds[last] = push_value(&cmds[last]);
    item::mk(
        K::CommaExpression { commands: cmds },
        None,
        None,
        item::prec::PRIMARY,
        None,
    )
}

/// Branch clones flush the values that were already on the parent stack into
/// their output lists. When both arms retain the same prefix by identity, that
/// prefix stays on the parent stack and must not be repeated inside a ternary.
fn remove_shared_stack_prefix_from_branches(
    on_true: &mut Vec<It>,
    on_false: &mut Vec<It>,
    stack: &mut Stack,
) {
    let baseline: Vec<It> = (1..=stack.len())
        .rev()
        .map(|depth| stack.peek_n(depth))
        .collect();
    let mut shared = 0;
    for (index, value) in baseline.iter().enumerate() {
        let Some(true_push) = on_true.get(index) else {
            break;
        };
        let Some(false_push) = on_false.get(index) else {
            break;
        };
        let true_value = match &true_push.borrow().k {
            K::Push { .. } => true_push.borrow().value.clone(),
            _ => None,
        };
        let false_value = match &false_push.borrow().k {
            K::Push { .. } => false_push.borrow().value.clone(),
            _ => None,
        };
        if true_value
            .as_ref()
            .is_some_and(|item| Rc::ptr_eq(item, value))
            && false_value
                .as_ref()
                .is_some_and(|item| Rc::ptr_eq(item, value))
        {
            shared += 1;
        } else {
            break;
        }
    }
    if shared > 0 {
        on_true.drain(0..shared);
        on_false.drain(0..shared);
    }
}

fn push_value(push_item: &It) -> It {
    push_item
        .borrow()
        .value
        .clone()
        .unwrap_or_else(|| Rc::clone(push_item))
}

/// `invert` (GraphTargetItem.invert) via the translate-level implementation.
pub fn invert_item(expr: &It) -> It {
    super::translate::invert_public(expr)
}

/// `checkContinueAtTheEnd` (Graph.java orig 3120).
pub fn check_continue_at_the_end(commands: &mut Vec<It>, loop_id: u64) {
    if commands.is_empty() {
        return;
    }
    let mut i: isize = commands.len() as isize - 1;
    while i >= 0 {
        let k = &commands[i as usize].borrow().k;
        if matches!(k, K::Continue { .. } | K::Break { .. }) {
            i -= 1;
            continue;
        }
        break;
    }
    if (i + 1) < commands.len() as isize - 1 {
        let keep = (i + 2).max(0) as usize;
        commands.truncate(keep);
    }
    if let Some(last) = commands.last() {
        if matches!(&last.borrow().k, K::Continue { loop_id: lid } if *lid == loop_id as i64) {
            commands.pop();
        }
    }
}

/// `getContinuesCommands` (Graph.java).
pub fn get_continues_commands(commands: &[It], result: &mut Vec<Vec<It>>, loop_id: u64) {
    for c in commands {
        match &c.borrow().k {
            K::Continue { loop_id: cid } if *cid == loop_id as i64 => {
                result.push(vec![c.clone()]);
            }
            K::If {
                on_true, on_false, ..
            } => {
                get_continues_commands(on_true, result, loop_id);
                get_continues_commands(on_false, result, loop_id);
            }
            K::UniversalLoop { commands, .. }
            | K::While { commands, .. }
            | K::DoWhile { commands, .. }
            | K::For { commands, .. } => {
                get_continues_commands(commands, result, loop_id);
            }
            _ => {}
        }
    }
}

fn make_all_branch_commands(commands: &Output, stack: &mut Stack) {
    // FFDec's makeAllBranchCommands delegates to makeAllCommands, which calls
    // TranslateStack.finishBlock on the same branch output list. This flushes
    // values left on the branch stack into PushItems before branch analysis.
    stack.finish_block(commands, true);
    // A dup followed by setlocal leaves the other copy as the branch
    // result. finish_block flushes that value before the queued store.
    // Fold only the matched pair so the initializer is evaluated once,
    // on the correct arm of the conditional.
    let mut list = commands.borrow_mut();
    let [.., init, pushed, store] = list.as_slice() else { return };
    let temp = match &init.borrow().k {
        K::SetTemporary { temp, suffix, .. } if suffix == "dup" => *temp,
        _ => return,
    };
    if !matches!(pushed.borrow().k, K::Push { .. }) {
        return;
    }
    let Some((assignment, _, _)) = local_store(store) else { return };
    if !matches!(store.borrow().k, K::SetLocal { directly_caused_by_dup: true, .. })
        || pushed.borrow().value.as_ref().and_then(item::temp_index) != Some(temp)
        || assignment.borrow().value.as_ref().and_then(item::temp_index) != Some(temp)
    {
        return;
    }
    let source = init.borrow().value.clone();
    assignment.borrow_mut().value = source;
    pushed.borrow_mut().value = Some(assignment);
    let pushed = pushed.clone();
    let start = list.len() - 3;
    list.truncate(start);
    list.push(pushed);
}

fn logical_binop(op: BinOp, left: It, right: It, src: usize) -> It {
    item::mk(
        K::BinaryOp {
            op,
            left,
            right,
            coerce_left: op.coerce_left().map(str::to_string),
            coerce_right: op.coerce_right().map(str::to_string),
        },
        Some(src),
        Some(src),
        op.precedence(),
        None,
    )
}

fn remove_short_circuit_temporary(expression: &It, output: &Output, stack: &mut Stack) {
    let expression = item::not_coerced_no_dup(expression);
    let temp = match &expression.borrow().k {
        K::Duplicate { temp } => *temp,
        _ => return,
    };
    let matches_tail = output.borrow().last().is_some_and(|last| {
        matches!(&last.borrow().k, K::SetTemporary { temp: set_temp, .. } if *set_temp == temp)
    });
    if matches_tail {
        output.borrow_mut().pop();
        stack.move_to_stack(output);
    }
}

/// `Graph.check`'s short-circuit branch case (Graph.java orig 4897): a
/// branch that pops the previous value and leaves a pushed value represents
/// a logical operator, not a statement-level if.
fn compose_short_circuit(
    expression: &It,
    on_true: &[It],
    on_false: &[It],
    stack: &mut Stack,
    output: &Output,
    src: usize,
) -> bool {
    let simple_pop_push = on_true.len() == 2
        && matches!(on_true[0].borrow().k, K::Pop { .. })
        && matches!(on_true[1].borrow().k, K::Push { .. });
    if stack.is_empty()
        && on_false.is_empty()
        && simple_pop_push
        && compose_duplicated_condition(expression, on_true, stack, output, src)
    {
        return true;
    }
    if stack.is_empty()
        || !(on_true.len() == 1 && matches!(on_true[0].borrow().k, K::Pop { .. })
            || (on_true.len() >= 2
                && matches!(on_true[0].borrow().k, K::Pop { .. })
                && on_true
                    .last()
                    .is_some_and(|item| matches!(item.borrow().k, K::Push { .. }))))
    {
        return false;
    }
    if on_true.len() == 1 {
        return true;
    }

    let right = on_true.last().map(push_value).expect("checked Push tail");
    let previous = item::through_duplicate(&stack.pop());
    let left = item::not_coerced_no_dup(expression);
    let inverted_left = if item::is_not(&left) {
        left.borrow().value.clone().unwrap_or_else(|| left.clone())
    } else {
        invert_item(&left)
    };

    let left_matches_previous =
        item::is_duplicate(&left) || Rc::ptr_eq(&item::not_coerced(&left), &previous);
    if left_matches_previous {
        remove_short_circuit_temporary(&left, output, stack);
        let previous_value = item::not_coerced_no_dup(&previous);
        let right_value = item::not_coerced_no_dup(&right);
        if matches!(previous_value.borrow().k, K::False) {
            stack.push(right);
        } else if matches!(right_value.borrow().k, K::False) {
            stack.push(previous);
        } else {
            stack.push(logical_binop(BinOp::Or, previous, right, src));
        }
        return true;
    }

    let inverted_matches_previous = item::is_duplicate(&item::not_coerced_no_dup(&inverted_left))
        || Rc::ptr_eq(&item::not_coerced(&inverted_left), &previous);
    if inverted_matches_previous {
        remove_short_circuit_temporary(&inverted_left, output, stack);
        let previous_value = item::not_coerced_no_dup(&previous);
        let right_value = item::not_coerced_no_dup(&right);
        if matches!(previous_value.borrow().k, K::True) {
            stack.push(right);
        } else if matches!(right_value.borrow().k, K::True) {
            stack.push(previous);
        } else {
            stack.push(logical_binop(BinOp::And, previous, right, src));
        }
        return true;
    }

    let previous_value = item::not_coerced_no_dup(&previous);
    let left = if matches!(previous_value.borrow().k, K::False) {
        let left = invert_item(&left);
        let left_value = item::not_coerced_no_dup(&left);
        let right_value = item::not_coerced_no_dup(&right);
        if matches!(left_value.borrow().k, K::True) {
            stack.push(right);
        } else if matches!(right_value.borrow().k, K::True) {
            stack.push(left);
        } else {
            stack.push(logical_binop(BinOp::And, left, right, src));
        }
        return true;
    } else {
        left
    };
    if matches!(previous_value.borrow().k, K::True) {
        let left_value = item::not_coerced_no_dup(&left);
        let right_value = item::not_coerced_no_dup(&right);
        if matches!(left_value.borrow().k, K::False) {
            stack.push(right);
        } else if matches!(right_value.borrow().k, K::False) {
            stack.push(left);
        } else {
            stack.push(logical_binop(BinOp::Or, left, right, src));
        }
        return true;
    }

    stack.push(previous);
    false
}

/// Recover logical expressions whose duplicated left operand was moved into
/// a `SetTemporary` immediately before the branch. In this shape the stack is
/// empty after popping the branch condition, so the duplicate itself carries
/// the only reference to the saved operand.
fn compose_duplicated_condition(
    expression: &It,
    on_true: &[It],
    stack: &mut Stack,
    output: &Output,
    src: usize,
) -> bool {
    let condition = item::not_coerced_no_dup(expression);
    // `IfItem` stores `invert_item(expression)` as its test. Thus a raw
    // duplicate here means the right operand runs when the saved value is
    // false (`left || right`); a negated duplicate means it runs when true.
    let (duplicate, op) = match &condition.borrow().k {
        K::Duplicate { .. } => (condition.clone(), BinOp::Or),
        K::UnaryOp {
            op: super::item::UnOp::Not,
            ..
        } => {
            let Some(inner) = condition.borrow().value.clone() else {
                return false;
            };
            if !item::is_duplicate(&item::not_coerced_no_dup(&inner)) {
                return false;
            }
            (item::not_coerced_no_dup(&inner), BinOp::And)
        }
        _ => return false,
    };
    let Some(right_push) = on_true.last() else {
        return false;
    };
    let right = push_value(right_push);
    let left = item::through_duplicate(&duplicate);
    remove_short_circuit_temporary(&duplicate, output, stack);
    stack.push(logical_binop(op, left, right, src));
    true
}

fn stack_is_empty_and_has_pops(stack: &Stack) -> bool {
    // `printGraph` marks this when TranslateStack.emptyPopCount increases.
    stack.empty_pop_count > 0
}

// ---------------------------------------------------------------------------
// Driver: `AVM2Graph.translateViaGraph` (orig 804) + `Graph.translate`
// (orig 1117) subset — graph → throw states → loops → printGraph.

use super::loops::detect_loops;
use super::throwstates::get_throw_states;

/// `SecondPassData` (Graph.java + SecondPassData.java). A pass rebuilds all
/// graph-local state; only these switch-analysis hints survive the rebuild.
#[derive(Debug, Clone, Default)]
struct SecondPassData {
    switch_cases: Vec<Vec<PKey>>,
    switch_breaks: Vec<PKey>,
}

struct GraphPassResult {
    items: Vec<It>,
    second_pass_data: SecondPassData,
}

/// Decompile one method body through the fd graph pipeline. FFDec always
/// rebuilds the graph after `prepareSecondPass`, passing only the switch
/// case/break hints into loop detection; mirror that lifecycle here.
#[allow(clippy::too_many_arguments)]
pub fn decompile_body(
    abc: &swfdec_abc::Abc,
    body: &swfdec_abc::model::MethodBody,
    body_index: usize,
    insns: &[crate::insn::Insn],
    path: &str,
) -> Result<Vec<It>, String> {
    decompile_body_with_context(
        abc,
        body,
        body_index,
        insns,
        path,
        &MethodContext::default(),
    )
}

/// Context that must stay identical across both graph passes.
pub(crate) struct MethodContext {
    pub class_index: i32,
    pub script_index: i32,
    pub is_static: bool,
    pub local_reg_names: HashMap<i32, String>,
    pub scope_stack: Vec<It>,
    pub local_scope_stack: Vec<It>,
    pub call_stack: Vec<usize>,
    pub external_static_const_traits: std::sync::Arc<crate::classgen::StaticConstTraits>,
    pub player_traits: std::sync::Arc<crate::classgen::PlayerTraits>,
}

impl Default for MethodContext {
    fn default() -> Self {
        Self {
            class_index: -1,
            script_index: 0,
            is_static: false,
            local_reg_names: HashMap::new(),
            scope_stack: Vec::new(),
            local_scope_stack: Vec::new(),
            call_stack: Vec::new(),
            external_static_const_traits: Default::default(),
            player_traits: std::sync::Arc::default(),
        }
    }
}

// AVM2Graph.check: an E4X filter is compiled as a checkfilter followed
// by enumeration into a fresh XMLList. Inside a for update the whole
// sequence must be an expression; a statement loop cannot be printed there.
fn fold_xml_updates(items: &mut Vec<It>) {
    for it in items {
        process_nested_lists(it, &mut fold_xml_updates);
        if let K::For { final_commands, .. } = &mut it.borrow_mut().k {
            if let Some((target, filter)) = xml_update(final_commands) {
                target.borrow_mut().value = Some(filter);
                *final_commands = vec![target];
            }
        }
    }
}

fn xml_update(commands: &[It]) -> Option<(It, It)> {
    let (a, b, create, enumeration, target) = match commands {
        [a, b, c, e, t] => (a, b, c, e, t),
        [a, b, c, p, e, t]
            if matches!(p.borrow().k, K::Push { .. })
                && p.borrow()
                    .value
                    .as_ref()
                    .is_some_and(|v| matches!(v.borrow().k, K::NewActivation { .. }))
                && matches!(t.borrow().k, K::SetSlot { .. }) =>
        {
            (a, b, c, e, t)
        }
        _ => return None,
    };
    let store = |it: &It| match it.borrow().k {
        K::SetLocal {
            reg,
            compound_operator: None,
            ..
        } => Some(reg),
        _ => None,
    };
    let value = |it: &It| it.borrow().value.as_ref().map(item::not_coerced_no_dup);
    let (input, counter) = if matches!(value(a)?.borrow().k, K::Int(0)) {
        (b, a)
    } else if matches!(value(b)?.borrow().k, K::Int(0)) {
        (a, b)
    } else {
        return None;
    };
    let source = store(input)?;
    let index = store(counter)?;
    let result = store(create)?;
    let collection = match &value(input)?.borrow().k {
        K::FilteredCheck { object } => object.clone(),
        _ => return None,
    };
    if !matches!(target.borrow().k, K::SetLocal { .. } | K::SetSlot { .. })
        || item::local_reg(&value(target)?) != Some(result)
    {
        return None;
    }
    let ctor = value(create)?;
    let ctor = ctor.borrow();
    let K::Construct { object, args } = &ctor.k else {
        return None;
    };
    let is_xml = match &object.borrow().k {
        K::GetLex { raw, .. } => raw == "XMLList",
        K::GetProperty { prop, .. } => matches!(&prop.borrow().k,
            K::FullMultiname { resolved: Some(name), .. } if name == "XMLList"),
        _ => false,
    };
    if !is_xml
        || args.len() != 1
        || !matches!(&args[0].borrow().k, K::Str{value,..} if value.is_empty())
    {
        return None;
    }
    let node = enumeration.borrow();
    let (body, iterator) = match &node.k {
        K::ForEachIn {
            commands, iterator, ..
        } => (commands, item::local_reg(iterator)),
        K::While {
            commands,
            expression,
            ..
        } if expression.last().is_some_and(|test| {
            matches!(&test.borrow().k, K::HasNext { obj, index: idx }
                if item::local_reg(obj)==Some(source) && item::local_reg(idx)==Some(index))
        }) =>
        {
            (commands, None)
        }
        _ => return None,
    };
    let [dup, bind, with, condition, end] = body.as_slice() else {
        return None;
    };
    let temp = item::temp_index(dup)?;
    if !matches!(dup.borrow().k, K::SetTemporary { .. })
        || item::temp_index(&value(bind)?) != Some(temp)
        || !matches!(&with.borrow().k, K::With { scope, .. } if item::temp_index(scope)==Some(temp))
        || !matches!(end.borrow().k, K::WithEnd { .. })
    {
        return None;
    }
    let expected = iterator.unwrap_or(store(bind)?);
    let cond = condition.borrow();
    let K::If {
        expression,
        on_true,
        on_false,
        ..
    } = &cond.k
    else {
        return None;
    };
    if !on_false.is_empty() || on_true.len() != 1 {
        return None;
    }
    let write = on_true[0].borrow();
    let K::SetProperty {
        object: Some(dest),
        prop,
        compound_operator: None,
        ..
    } = &write.k
    else {
        return None;
    };
    if item::local_reg(dest) != Some(result)
        || item::local_reg(write.value.as_ref()?) != Some(expected)
        || !matches!(&prop.borrow().k, K::FullMultiname { name: Some(n), .. } if item::local_reg(n)==Some(index))
    {
        return None;
    }
    Some((
        target.clone(),
        item::mk(
            K::Filter {
                collection,
                expression: expression.clone(),
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        ),
    ))
}

pub(crate) fn decompile_body_with_context(
    abc: &swfdec_abc::Abc,
    body: &swfdec_abc::model::MethodBody,
    body_index: usize,
    insns: &[crate::insn::Insn],
    path: &str,
    context: &MethodContext,
) -> Result<Vec<It>, String> {
    decompile_with_stack_report(abc, body, body_index, insns, path, context, &mut None)
}

pub(crate) fn decompile_with_stack_report(
    abc: &swfdec_abc::Abc,
    body: &swfdec_abc::model::MethodBody,
    body_index: usize,
    insns: &[crate::insn::Insn],
    path: &str,
    context: &MethodContext,
    spill_peak: &mut Option<usize>,
) -> Result<Vec<It>, String> {
    let first = decompile_body_pass(abc, body, body_index, insns, path, context, None)?;
    let second = decompile_body_pass(
        abc,
        body,
        body_index,
        insns,
        path,
        context,
        Some(&first.second_pass_data),
    )?;
    let mut items = second.items;
    let lowered;
    let insns = if contains_unresolved_pop(&items) {
        if let Some((code,peak)) = stack_spill::lower(abc, body, insns) {
            lowered = code;
            let pass = decompile_body_pass(abc,body,body_index,&lowered,path,context,None)?;
            let retry = decompile_body_pass(abc,body,body_index,&lowered,path,context,Some(&pass.second_pass_data))?;
            if !contains_unresolved_pop(&retry.items) {
                *spill_peak=Some(peak);
                items = retry.items;
                lowered.as_slice()
            } else {insns}
        } else {insns}
    } else {insns};
    if body.exceptions.iter().any(|e| e.type_index == 0 && e.name_index == 0) {
        finally::fold_return_spills(&mut items, insns);
    }
    fix_switch_ends_recursive(&mut items);
    fold_xml_updates(&mut items);
    let mut enumeration_iterators = Vec::new();
    restore_single_iteration_enumerations(&mut items, &mut enumeration_iterators, insns);
    if body.exceptions.is_empty() {
        fold_dynamic_call_receivers(&mut items, insns);
        fold_property_updates(&mut items, insns);
        fold_stack_chained_properties(&mut items, insns);
    }
    inject_root_local_declarations(abc, body, insns, &mut items, &enumeration_iterators);
    if body.exceptions.is_empty() {
        fold_number_local_property_chains(&mut items, insns, &HashSet::new());
        fold_typed_construction_chains(&mut items, insns, &HashMap::new());
    }
    remove_store_activation_items(&mut items);
    // Branch and swap folding can leave temp reads embedded in expressions
    // after their standalone writes have been consumed.
    resolve_orphan_temporaries(&mut items);
    fold_chained_assignments_recursive(&mut items);
    remove_unused_temporary_declarations(&mut items);
    inject_root_local_declarations(abc, body, insns, &mut items, &enumeration_iterators);
    restore_typed_try_null_epilogue(abc, body, insns, &mut items);
    restore_try_throw_epilogue(abc, body, insns, &mut items);
    restore_guarded_try_return(insns, &mut items);
    move_terminal_local_return(abc, body, insns, &mut items);
    if insns.iter().any(|i| i.name == "pushwith") {
        restore_with_blocks(&mut items, insns);
    }
    Ok(items)
}

// Pair the actual scope objects after XML filters and temporary locals
// have been folded. Never move statements across unmatched scope edges.
fn restore_with_blocks(items: &mut Vec<It>, code: &[crate::insn::Insn]) {
    for it in items.iter() {
        process_nested_lists(it, &mut |nested| restore_with_blocks(nested, code));
    }
    let mut starts = Vec::new();
    let mut pos = 0;
    while pos < items.len() {
        let end = match &items[pos].borrow().k {
            K::With { scope, items } if items.is_empty() => {
                starts.push((pos, scope.clone()));
                None
            }
            K::WithEnd { scope } => Some(scope.clone()),
            _ => None,
        };
        if let Some(end) = end {
            if let Some((start, scope)) = starts.pop() {
                if Rc::ptr_eq(&end, &scope) {
                    let mut commands: Vec<_> = items.drain(start + 1..=pos).collect();
                    commands.pop();
                    // A handler reinstalls the same saved with object before
                    // newcatch. Its lexical with is already outside the try.
                    for cmd in &commands {
                        if let K::Try { catch_commands, .. } = &mut cmd.borrow_mut().k {
                            for body in catch_commands {
                                let restored = body.first().is_some_and(|first| {
                                    let b = first.borrow();
                                    let K::With { scope: other, items } = &b.k else { return false };
                                    items.is_empty() && item::local_reg(other).is_some()
                                        && item::local_reg(other) == item::local_reg(&scope)
                                        && b.src.and_then(|ip| code.get(ip + 1))
                                            .is_some_and(|i| i.name == "newcatch")
                                });
                                if restored {
                                    body.remove(0);
                                }
                            }
                        }
                    }
                    if let K::With { items: body, .. } = &mut items[start].borrow_mut().k {
                        *body = commands;
                    }
                    pos = start;
                }
            }
        }
        pos += 1;
    }
}

// ASC requires a visible return after a terminal try/catch. Move the
// original local read only if no exception path can reach it and returning
// Object cannot introduce a throwing conversion outside the protected range.
fn move_terminal_local_return(
    abc: &Abc, body: &swfdec_abc::model::MethodBody,
    code: &[crate::insn::Insn], items: &mut Vec<It>,
) {
    let Some(method) = abc.methods.get(body.method as usize) else { return };
    if body.exceptions.len() != 1 || crate::classgen::type_name(abc, method.return_type) != "Object"
        || !matches!(code, [.., throw, ret] if throw.name == "throw" && ret.name == "returnvoid")
        || has_unresolved_terminal_transfer(items) { return; }
    let Some(last) = items.last().cloned() else { return };
    let mut node = last.borrow_mut();
    let K::Try { try_commands, catch_commands, finally_commands, .. } = &mut node.k else { return };
    if !finally_commands.is_empty() || !matches!(catch_commands.as_slice(),
        [handler] if handler.last().is_some_and(|x| matches!(x.borrow().k, K::Throw))) { return; }
    let Some(ret) = try_commands.last() else { return };
    if matches!(ret.borrow().k, K::ReturnValue) && ret.borrow().value.as_ref()
        .is_some_and(|v| matches!(v.borrow().k, K::LocalReg { .. })) {
        items.push(try_commands.pop().unwrap());
    }
}

// The graph can hoist the return after a catch into a guard clause.
// Restore the original branch layout for ASC, which requires a terminal
// return outside try/catch. Move the existing return, never synthesize one.
fn restore_guarded_try_return(code: &[crate::insn::Insn], items: &mut [It]) {
    let [.., guard, handler] = items else { return };
    if !matches!(handler.borrow().k, K::Try { .. })
        || !commands_return_or_throw(std::slice::from_ref(handler))
        || has_unresolved_terminal_transfer(std::slice::from_ref(handler))
    {
        return;
    }
    let mut guard = guard.borrow_mut();
    let K::If { expression, on_true, on_false, .. } = &mut guard.k else { return };
    let [ret] = on_true.as_slice() else { return };
    let Some((ret_ins, prefix)) = code.split_last() else { return };
    let Some(literal) = prefix.iter().rev().find(|i| !matches!(i.name, "debugline" | "debugfile" | "debug")) else {
        return;
    };
    if !on_false.is_empty() || !matches!(ret.borrow().k, K::ReturnValue)
        || ret.borrow().src != Some(code.len() - 1) || ret_ins.name != "returnvalue"
        || !code.iter().any(|i| matches!(i.name, "iffalse" | "iftrue")
            && i.target() == Some(literal.offset))
    {
        return;
    }
    *expression = invert_item(expression);
    std::mem::swap(&mut on_true[0], handler);
}

/// Preserve an actual throw following the compiler's catch cleanup.
/// Do not manufacture a return or guess the exception type or message.
fn restore_try_throw_epilogue(
    abc: &Abc,
    body: &swfdec_abc::model::MethodBody,
    code: &[crate::insn::Insn],
    items: &mut Vec<It>,
) {
    if body.exceptions.is_empty() || !items.last().is_some_and(|it| matches!(it.borrow().k, K::Try { .. }))
        || has_unresolved_terminal_transfer(items) || !commands_return_or_throw(items)
    {
        return;
    }
    // Preserve instruction indices when skipping debug records in the cleanup.
    let mut tail = code.iter().enumerate().rev()
        .filter(|(_, i)| !matches!(i.name, "debugline" | "debugfile" | "debug"));
    let Some((throw_src, throw)) = tail.next() else { return };
    let Some((ctor_src, ctor)) = tail.next() else { return };
    let Some((arg_src, string)) = tail.next() else { return };
    let Some((_, find)) = tail.next() else { return };
    if throw.name != "throw" || ctor.name != "constructprop" || string.name != "pushstring"
        || find.name != "findpropstrict" || ctor.values != [find.values[0], 1]
        || !tail.map(|(_, i)| i.name).take(3).eq(["kill", "popscope", "throw"])
    {
        return;
    }
    let Some(message) = abc.pool.string(string.values[0] as u32) else { return };
    let index = find.values[0] as u32;
    if !abc.pool.multiname(index).is_some_and(|mn| mn.kind == swfdec_abc::model::mn_kind::QNAME) {
        return;
    }
    let object = super::behav::type_of_chain(Names::new(abc).get_name_with_ns(index, false));
    let arg = item::mk(K::Str { value: message.to_owned(), number_value: None },
        Some(arg_src), None, item::prec::PRIMARY, None);
    let value = item::mk(K::Construct { object, args: vec![arg] },
        Some(ctor_src), None, item::prec::PRIMARY, None);
    items.push(item::mk(K::Throw, Some(throw_src), None, item::prec::NOPRECEDENCE, Some(value)));
}

/// Adobe ASC can reject a typed method ending in a try/catch even when both
/// arms structurally end in a return or throw. FFDec's graph omits the dead post-catch cleanup block;
/// keep its *original* null return in this narrow source-compatibility case.
/// Do not guess a value, conceal a missing live edge, or add a return to an
/// ordinary terminal block.
fn restore_typed_try_null_epilogue(
    abc: &swfdec_abc::Abc,
    body: &swfdec_abc::model::MethodBody,
    insns: &[crate::insn::Insn],
    items: &mut Vec<It>,
) {
    let Some(return_type) = abc.methods.get(body.method as usize).map(|m| m.return_type) else {
        return;
    };
    if return_type == 0
        || !abc
            .pool
            .multiname(return_type)
            .and_then(|name| abc.pool.string(name.name))
            .is_some_and(|name| name != "void")
    {
        return;
    }

    let Some((previous_return, push, ret)) = typed_try_null_epilogue(insns, &body.exceptions) else {
        return;
    };
    let Some(last) = items.last() else { return };
    {
        let terminal = last.borrow();
        let K::Try { try_commands, catch_commands, finally_commands, .. } = &terminal.k else {
            return;
        };
        if !finally_commands.is_empty()
            || catch_commands.is_empty()
            || has_unresolved_terminal_transfer(items)
            || !commands_return_or_throw(try_commands)
            || !catch_commands.iter().all(|commands| commands_return_or_throw(commands))
            || !catch_commands.iter().any(|commands| {
                commands.last().is_some_and(|command| {
                    let command = command.borrow();
                    matches!(command.k, K::ReturnValue) && command.src == Some(previous_return)
                })
            })
        {
            return;
        }
    }

    let value = item::mk(K::Null, Some(push), None, item::prec::PRIMARY, None);
    items.push(item::mk(
        K::ReturnValue,
        Some(ret),
        None,
        item::prec::NOPRECEDENCE,
        Some(value),
    ));
}

fn has_unresolved_terminal_transfer(items: &[It]) -> bool {
    let mut pending = items.to_vec();
    let mut seen = HashSet::new();
    while let Some(item) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&item)) {
            continue;
        }
        if matches!(item.borrow().k, K::Goto { .. } | K::Break { .. } | K::Continue { .. }) {
            return true;
        }
        pending.extend(super::behav::sub_items(&item));
    }
    false
}

fn commands_return_or_throw(items: &[It]) -> bool {
    let Some(last) = items.last() else { return false };
    match &last.borrow().k {
        K::ReturnValue | K::Throw => true,
        K::If { on_true, on_false, .. } => {
            commands_return_or_throw(on_true) && commands_return_or_throw(on_false)
        }
        K::Try { try_commands, catch_commands, finally_commands, .. } => {
            finally_commands.is_empty()
                && !catch_commands.is_empty()
                && commands_return_or_throw(try_commands)
                && catch_commands.iter().all(|commands| commands_return_or_throw(commands))
        }
        _ => false,
    }
}

/// Recognize the actual catch epilogue: return, unwind scope/local (dead),
/// and a second literal null return. An unreachable assembler jump at a
/// protected range's end can point there; reject all possible live entries.
fn typed_try_null_epilogue(
    insns: &[crate::insn::Insn],
    exceptions: &[swfdec_abc::model::ExceptionInfo],
) -> Option<(usize, usize, usize)> {
    let ret = insns.len().checked_sub(1)?;
    let push = ret.checked_sub(1)?;
    if insns[ret].name != "returnvalue" || insns[push].name != "pushnull" {
        return None;
    }
    let prefix = insns.get(..push)?;
    let terminal = prefix
        .iter()
        .rposition(|ins| !matches!(ins.name, "popscope" | "kill" | "debugline" | "debugfile" | "debug" | "nop"))?;
    let cleanup = prefix.get(terminal + 1..)?;
    if prefix[terminal].name != "returnvalue"
        || !cleanup.iter().any(|ins| ins.name == "popscope")
        || !cleanup.iter().any(|ins| ins.name == "kill")
    {
        return None;
    }
    let first_dead = cleanup[0].offset;
    let earlier_return = prefix[terminal].offset;
    if !exceptions.iter().any(|ex| ex.target as usize <= earlier_return)
        || exceptions
            .iter()
            .any(|ex| ex.target as usize >= first_dead || ex.end as usize > first_dead)
    {
        return None;
    }
    for (index, ins) in insns.iter().enumerate() {
        for &target in &ins.targets {
            if target < first_dead {
                continue;
            }
            // The compiler emits a jump over the catch at the exclusive end
            // of the protected block, even when a return immediately precedes
            // it. With no incoming explicit edge this is not a live path.
            let dead_protected_end_jump = target == insns[push].offset
                && ins.is_jump()
                && index > 0
                && insns[index - 1].name == "returnvalue"
                && exceptions.iter().any(|ex| ex.end as usize == ins.offset)
                && !exceptions.iter().any(|ex| ex.target as usize == ins.offset)
                && !insns.iter().any(|other| other.targets.contains(&ins.offset));
            if !dead_protected_end_jump {
                return None;
            }
        }
    }
    Some((terminal, push, ret))
}

fn fold_chained_assignments_recursive(items: &mut Vec<It>) {
    for item in items.iter() {
        process_nested_lists(item, &mut |nested| {
            fold_chained_assignments_recursive(nested)
        });
    }

    let mut locals = HashMap::new();
    let mut temporaries = HashMap::new();
    let mut activation_slots = HashMap::new();
    let mut index = 0;
    while index + 1 < items.len() {
        let inner = items[index].clone();
        let outer = items[index + 1].clone();
        let inner_assignment = chain_assignment_node(&inner);
        let outer_assignment = chain_assignment_node(&outer);
        let inner_value = inner_assignment.as_ref().and_then(chain_assignment_value);
        let outer_value = outer_assignment.as_ref().and_then(chain_assignment_value);
        let chained_value = match (inner_value, outer_value) {
            (Some(inner_value), Some(outer_value)) => {
                let inner_resolved =
                    resolve_chain_alias(&inner_value, &locals, &temporaries, &activation_slots);
                let outer_resolved =
                    resolve_chain_alias(&outer_value, &locals, &temporaries, &activation_slots);
                match (inner_resolved, outer_resolved) {
                    (Some(inner_resolved), Some(outer_resolved)) => {
                        (is_chain_value(&inner_resolved)
                            && is_chain_value(&outer_resolved)
                            && chain_values_share_origin(
                                &inner_value,
                                &outer_value,
                                &locals,
                                &temporaries,
                                &activation_slots,
                            )
                            && !super::behav::has_side_effect(&inner_resolved)
                            && !super::behav::has_side_effect(&outer_resolved)
                            && super::equal::value_equals(&inner_resolved, &outer_resolved)
                            && inner_assignment
                                .as_ref()
                                .zip(outer_assignment.as_ref())
                                .is_some_and(|(inner, outer)| {
                                    chain_targets_compatible(
                                        inner,
                                        outer,
                                        &inner_value,
                                        &outer_value,
                                        &locals,
                                        &temporaries,
                                    )
                                }))
                        .then_some(inner_resolved)
                    }
                    _ => None,
                }
            }
            _ => None,
        };

        if let Some(value) = chained_value {
            if let (Some(inner_assignment), Some(outer_assignment)) =
                (inner_assignment, outer_assignment)
            {
                inline_chain_target_aliases(
                    &inner_assignment,
                    &locals,
                    &temporaries,
                    &activation_slots,
                );
                inline_chain_target_aliases(
                    &outer_assignment,
                    &locals,
                    &temporaries,
                    &activation_slots,
                );
                inner_assignment.borrow_mut().value = Some(value);
                outer_assignment.borrow_mut().value = Some(inner_assignment);
            }
            items.remove(index);
            continue;
        }

        remember_chain_definition(&inner, &mut locals, &mut temporaries, &mut activation_slots);
        index += 1;
    }
    if let Some(last) = items.last() {
        remember_chain_definition(last, &mut locals, &mut temporaries, &mut activation_slots);
    }
}

fn chain_assignment_value(item: &It) -> Option<It> {
    let borrowed = item.borrow();
    match borrowed.k {
        K::SetProperty {
            compound_value: None,
            compound_operator: None,
            ..
        }
        | K::InitProperty {
            compound_value: None,
            compound_operator: None,
            ..
        }
        | K::SetSlot {
            compound_value: None,
            compound_operator: None,
            ..
        }
        | K::SetSuper {
            compound_value: None,
            compound_operator: None,
            ..
        } => borrowed.value.clone(),
        _ => None,
    }
}

fn chain_assignment_node(item: &It) -> Option<It> {
    let borrowed = item.borrow();
    if matches!(
        borrowed.k,
        K::SetProperty { .. } | K::InitProperty { .. } | K::SetSlot { .. } | K::SetSuper { .. }
    ) {
        return Some(item.clone());
    }
    let nested = match &borrowed.k {
        K::Push { .. } | K::Duplicate { .. } | K::DuplicateSource { .. } => borrowed.value.clone(),
        K::Pop { resolved_value, .. } => resolved_value.clone(),
        _ => None,
    };
    drop(borrowed);
    nested.as_ref().and_then(chain_assignment_node)
}

fn inline_chain_target_aliases(
    assignment: &It,
    locals: &HashMap<i32, It>,
    temporaries: &HashMap<i32, It>,
    activation_slots: &HashMap<i32, It>,
) {
    let receiver = {
        let borrowed = assignment.borrow();
        match &borrowed.k {
            K::SetProperty { object, .. } | K::InitProperty { object, .. } => object.clone(),
            K::SetSlot { slot_object, .. } => slot_object.clone(),
            K::SetSuper { object, .. } => Some(object.clone()),
            _ => None,
        }
    };
    let Some(receiver) = receiver else {
        return;
    };
    let Some(resolved) = resolve_chain_alias(&receiver, locals, temporaries, activation_slots)
    else {
        return;
    };
    if !matches!(
        resolved.borrow().k,
        K::This { .. } | K::FindProperty { .. } | K::Global
    ) {
        return;
    }

    let mut borrowed = assignment.borrow_mut();
    match &mut borrowed.k {
        K::SetProperty { object, .. } | K::InitProperty { object, .. } => {
            *object = Some(resolved);
        }
        K::SetSlot { slot_object, .. } => *slot_object = Some(resolved),
        K::SetSuper { object, .. } => *object = resolved,
        _ => {}
    }
}

fn chain_targets_compatible(
    inner: &It,
    outer: &It,
    inner_value: &It,
    outer_value: &It,
    locals: &HashMap<i32, It>,
    temporaries: &HashMap<i32, It>,
) -> bool {
    let same_optional = |left: &Option<It>, right: &Option<It>| match (left, right) {
        (Some(left), Some(right)) => super::equal::value_equals(left, right),
        (None, None) => true,
        _ => false,
    };
    let safe_receiver = |receiver: Option<&It>| {
        receiver.is_none_or(|value| {
            !is_activation_receiver(value) && !super::behav::has_side_effect(value)
        })
    };

    let a = inner.borrow();
    let b = outer.borrow();
    match (&a.k, &b.k) {
        (
            K::SetProperty {
                object: ao,
                prop: ap,
                is_static: as_,
                compound_operator: None,
                ..
            },
            K::SetProperty {
                object: bo,
                prop: bp,
                is_static: bs,
                compound_operator: None,
                ..
            },
        )
        | (
            K::InitProperty {
                object: ao,
                prop: ap,
                is_static: as_,
                compound_operator: None,
                ..
            },
            K::InitProperty {
                object: bo,
                prop: bp,
                is_static: bs,
                compound_operator: None,
                ..
            },
        ) => {
            as_ == bs
                && safe_receiver(ao.as_ref())
                && safe_receiver(bo.as_ref())
                && same_optional(ao, bo)
                && !super::equal::value_equals(ap, bp)
        }
        (
            K::SetSlot {
                slot_name: an,
                scope: asc,
                slot_object: ao,
                slot_index: ai,
                compound_operator: None,
                ..
            },
            K::SetSlot {
                slot_name: bn,
                scope: bsc,
                slot_object: bo,
                slot_index: bi,
                compound_operator: None,
                ..
            },
        ) => {
            let has_non_activation_owner = ao
                .as_ref()
                .or(asc.as_ref())
                .is_some_and(|owner| !is_activation_receiver(owner));
            has_non_activation_owner
                && (an != bn || ai != bi)
                && safe_receiver(ao.as_ref())
                && safe_receiver(bo.as_ref())
                && safe_receiver(asc.as_ref())
                && safe_receiver(bsc.as_ref())
                && same_optional(ao, bo)
                && same_optional(asc, bsc)
        }
        (
            K::SetSuper {
                object: ao,
                prop: ap,
                compound_operator: None,
                ..
            },
            K::SetSuper {
                object: bo,
                prop: bp,
                compound_operator: None,
                ..
            },
        ) => {
            !super::behav::has_side_effect(ao)
                && !super::behav::has_side_effect(bo)
                && same_super_receiver(ao, bo)
                && !super::equal::value_equals(ap, bp)
        }
        (
            K::SetSuper {
                object: ao,
                compound_operator: None,
                ..
            },
            K::SetProperty {
                object: bo,
                compound_operator: None,
                ..
            }
            | K::InitProperty {
                object: bo,
                compound_operator: None,
                ..
            },
        )
        | (
            K::SetProperty {
                object: bo,
                compound_operator: None,
                ..
            }
            | K::InitProperty {
                object: bo,
                compound_operator: None,
                ..
            },
            K::SetSuper {
                object: ao,
                compound_operator: None,
                ..
            },
        ) => {
            !is_activation_receiver(ao)
                && safe_receiver(bo.as_ref())
                && (chain_value_uses_alias(inner_value, locals, temporaries)
                    || chain_value_uses_alias(outer_value, locals, temporaries))
        }
        _ => false,
    }
}

fn chain_value_uses_alias(
    item: &It,
    locals: &HashMap<i32, It>,
    temporaries: &HashMap<i32, It>,
) -> bool {
    let borrowed = item.borrow();
    match &borrowed.k {
        K::LocalReg { reg, .. } => locals.contains_key(reg),
        K::Temporary { temp } | K::Duplicate { temp } | K::DuplicateSource { temp, .. } => {
            temporaries.contains_key(temp)
        }
        K::Push { .. } | K::Coerce { .. } | K::Convert { .. } | K::Parenthesis => borrowed
            .value
            .as_ref()
            .is_some_and(|value| chain_value_uses_alias(value, locals, temporaries)),
        _ => false,
    }
}

fn is_plain_super_receiver(item: &It) -> bool {
    let receiver = item::through_duplicate(item);
    let is_plain = matches!(receiver.borrow().k, K::This { .. } | K::FindProperty { .. });
    is_plain
}

fn same_super_receiver(left: &It, right: &It) -> bool {
    (is_plain_super_receiver(left) && is_plain_super_receiver(right))
        || super::equal::value_equals(left, right)
}

fn is_activation_receiver(item: &It) -> bool {
    matches!(item.borrow().k, K::NewActivation { .. })
}

fn is_chain_value(item: &It) -> bool {
    matches!(
        item.borrow().k,
        K::Undefined
            | K::Null
            | K::Bool(_)
            | K::Int(_)
            | K::Double(_)
            | K::Float(_)
            | K::Float4(_)
            | K::Decimal(_)
            | K::Nan
            | K::Str { .. }
            | K::LocalReg { .. }
    )
}

fn resolve_chain_alias(
    item: &It,
    locals: &HashMap<i32, It>,
    temporaries: &HashMap<i32, It>,
    activation_slots: &HashMap<i32, It>,
) -> Option<It> {
    let mut current = item.clone();
    let mut seen = HashSet::new();
    loop {
        if !seen.insert(Rc::as_ptr(&current) as usize) {
            return None;
        }
        let borrowed = current.borrow();
        let replacement = match &borrowed.k {
            K::LocalReg { reg, .. } => locals.get(reg).cloned(),
            K::Temporary { temp } | K::Duplicate { temp } | K::DuplicateSource { temp, .. } => {
                temporaries.get(temp).cloned()
            }
            K::GetSlot {
                slot_index,
                scope,
                slot_object,
                ..
            } if slot_object
                .as_ref()
                .or(scope.as_ref())
                .is_some_and(is_activation_receiver) =>
            {
                activation_slots.get(slot_index).cloned()
            }
            K::Push { .. } | K::Coerce { .. } | K::Convert { .. } | K::Parenthesis => {
                borrowed.value.clone()
            }
            K::Pop { resolved_value, .. } => resolved_value.clone(),
            _ => None,
        };
        drop(borrowed);
        let Some(replacement) = replacement else {
            return Some(current);
        };
        current = replacement;
    }
}

/// Keep adjacent equal-value writes separate unless the stack provenance
/// shows that both assignments consume one duplicated/evaluated value.
fn chain_values_share_origin(
    left: &It,
    right: &It,
    locals: &HashMap<i32, It>,
    temporaries: &HashMap<i32, It>,
    activation_slots: &HashMap<i32, It>,
) -> bool {
    fn follows_copy(item: &It, locals: &HashMap<i32, It>, temporaries: &HashMap<i32, It>) -> bool {
        let mut current = item.clone();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(Rc::as_ptr(&current) as usize) {
                return false;
            }
            let borrowed = current.borrow();
            let replacement = match &borrowed.k {
                K::Temporary { temp } | K::Duplicate { temp } | K::DuplicateSource { temp, .. } => {
                    return temporaries.contains_key(temp);
                }
                K::LocalReg { reg, .. } => locals.get(reg).cloned(),
                K::Push { .. } | K::Coerce { .. } | K::Convert { .. } | K::Parenthesis => {
                    borrowed.value.clone()
                }
                _ => None,
            };
            drop(borrowed);
            let Some(replacement) = replacement else {
                return false;
            };
            current = replacement;
        }
    }

    let duplicated = follows_copy(left, locals, temporaries)
        || follows_copy(right, locals, temporaries)
        || Rc::ptr_eq(left, right);
    duplicated
        && resolve_chain_alias(left, locals, temporaries, activation_slots)
            .zip(resolve_chain_alias(
                right,
                locals,
                temporaries,
                activation_slots,
            ))
            .is_some_and(|(left, right)| Rc::ptr_eq(&left, &right))
}

fn remember_chain_definition(
    item: &It,
    locals: &mut HashMap<i32, It>,
    temporaries: &mut HashMap<i32, It>,
    activation_slots: &mut HashMap<i32, It>,
) {
    let borrowed = item.borrow();
    match &borrowed.k {
        K::SetTemporary { temp, .. } => {
            if let Some(value) = borrowed.value.as_ref() {
                temporaries.insert(*temp, item::through_duplicate(value));
            }
        }
        K::SetLocal { reg, .. } => {
            if let Some(value) = borrowed.value.as_ref() {
                locals.insert(*reg, item::through_duplicate(value));
            }
        }
        K::SetSlot {
            slot_index,
            scope,
            slot_object,
            compound_value: None,
            compound_operator: None,
            ..
        } if slot_object
            .as_ref()
            .or(scope.as_ref())
            .is_some_and(is_activation_receiver) =>
        {
            if let Some(value) = borrowed.value.as_ref() {
                activation_slots.insert(*slot_index, item::through_duplicate(value));
            }
        }
        K::Declaration { assignment, .. } => {
            let assignment = assignment.borrow();
            match &assignment.k {
                K::SetLocal { reg, .. } => {
                    if let Some(value) = assignment.value.as_ref() {
                        locals.insert(*reg, item::through_duplicate(value));
                    }
                }
                K::SetSlot {
                    slot_index,
                    scope,
                    slot_object,
                    compound_value: None,
                    compound_operator: None,
                    ..
                } if slot_object
                    .as_ref()
                    .or(scope.as_ref())
                    .is_some_and(is_activation_receiver) =>
                {
                    if let Some(value) = assignment.value.as_ref() {
                        activation_slots.insert(*slot_index, item::through_duplicate(value));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn remove_unused_temporary_declarations(items: &mut Vec<It>) {
    let mut used = HashSet::new();
    let mut pending = items.clone();
    let mut seen = HashSet::new();
    while let Some(item) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&item) as usize) {
            continue;
        }
        let borrowed = item.borrow();
        match borrowed.k {
            K::Temporary { temp } | K::Duplicate { temp } | K::DuplicateSource { temp, .. } => {
                used.insert(temp);
            }
            _ => {}
        }
        pending.extend(super::behav::sub_items(&item));
        if let Some(value) = borrowed.value.clone() {
            pending.push(value);
        }
    }
    remove_unused_temporary_declarations_in_list(items, &used);
}

fn remove_unused_temporary_declarations_in_list(items: &mut Vec<It>, used: &HashSet<i32>) {
    items.retain(|item| match item.borrow().k {
        K::SetTemporary { temp, .. } => used.contains(&temp),
        _ => true,
    });
    for item in items.iter() {
        process_nested_lists(item, &mut |nested| {
            remove_unused_temporary_declarations_in_list(nested, used)
        });
    }
}

#[derive(Default)]
struct OrphanTemporary {
    reads: Vec<It>,
    initializer: Option<It>,
    local_alias: Option<It>,
    has_side_effect: bool,
}

fn resolve_orphan_temporaries(items: &mut Vec<It>) {
    let mut nodes = Vec::new();
    let mut pending = items.clone();
    let mut seen = HashSet::new();
    while let Some(item) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&item) as usize) {
            continue;
        }
        let value = item.borrow().value.clone();
        pending.extend(super::behav::sub_items(&item));
        if let Some(value) = value {
            pending.push(value);
        }
        nodes.push(item);
    }

    let definitions: HashSet<i32> = nodes
        .iter()
        .filter_map(|item| match item.borrow().k {
            K::SetTemporary { temp, .. } => Some(temp),
            _ => None,
        })
        .collect();
    let mut orphans: HashMap<i32, OrphanTemporary> = HashMap::new();
    for item in &nodes {
        let borrowed = item.borrow();
        let Some(temp) = item::temp_index(item).filter(|temp| *temp != 0) else {
            continue;
        };
        if matches!(borrowed.k, K::SetTemporary { .. }) || definitions.contains(&temp) {
            continue;
        }
        let orphan = orphans.entry(temp).or_default();
        orphan.reads.push(item.clone());
        if orphan.initializer.is_none() {
            if let Some(value) = borrowed.value.as_ref() {
                let value = item::through_duplicate(value);
                orphan.has_side_effect = super::behav::has_side_effect(&value);
                orphan.initializer = Some(value);
            }
        }
    }
    for orphan in orphans.values_mut() {
        let Some(initializer) = orphan.initializer.as_ref() else {
            continue;
        };
        for node in &nodes {
            let (reg, ty, value) = {
                let borrowed = node.borrow();
                let K::SetLocal {
                    reg,
                    ty,
                    hide_value: false,
                    ..
                } = &borrowed.k
                else {
                    continue;
                };
                let Some(value) = borrowed.value.as_ref() else {
                    continue;
                };
                let value_is_temporary = matches!(
                    value.borrow().k,
                    K::Temporary { .. } | K::Duplicate { .. } | K::DuplicateSource { .. }
                );
                if value_is_temporary {
                    continue;
                }
                (*reg, ty.clone(), item::through_duplicate(value))
            };
            if Rc::ptr_eq(&value, initializer) {
                orphan.local_alias = Some(item::mk(
                    K::LocalReg {
                        reg,
                        computed_value: None,
                        ty,
                        computed_result: None,
                        is_ct: false,
                    },
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                ));
                break;
            }
        }
    }
    if orphans.is_empty() {
        return;
    }

    let mut declared = HashSet::new();
    declare_orphan_temporary_statements(items, &orphans, &mut declared);
    let inline: HashMap<i32, It> = orphans
        .iter()
        .filter_map(|(temp, orphan)| {
            if declared.contains(temp) {
                return None;
            }
            orphan
                .local_alias
                .clone()
                .or_else(|| {
                    (!orphan.has_side_effect || orphan.reads.len() <= 1)
                        .then(|| orphan.initializer.clone())
                        .flatten()
                })
                .map(|replacement| (*temp, replacement))
        })
        .collect();
    inline_orphan_temporary_reads(items, &inline);
}

fn direct_temporary_read(item: &It) -> Option<It> {
    let borrowed = item.borrow();
    match borrowed.k {
        K::Temporary { .. } | K::Duplicate { .. } | K::DuplicateSource { .. } => Some(item.clone()),
        K::Push { .. } => borrowed.value.clone().filter(|value| {
            matches!(
                value.borrow().k,
                K::Temporary { .. } | K::Duplicate { .. } | K::DuplicateSource { .. }
            )
        }),
        _ => None,
    }
}

fn declare_orphan_temporary_statements(
    list: &mut Vec<It>,
    orphans: &HashMap<i32, OrphanTemporary>,
    declared: &mut HashSet<i32>,
) {
    let mut index = 0;
    while index < list.len() {
        let item = list[index].clone();
        if let Some(read) = direct_temporary_read(&item) {
            let temp = item::temp_index(&read).unwrap_or(0);
            if let Some(orphan) = orphans.get(&temp) {
                if orphan.local_alias.is_none()
                    && orphan.has_side_effect
                    && orphan.reads.len() > 1
                    && !declared.contains(&temp)
                {
                    if let Some(initializer) = orphan.initializer.clone() {
                        let (src, ls) = {
                            let borrowed = item.borrow();
                            (borrowed.src, borrowed.ls)
                        };
                        list[index] = item::mk(
                            K::SetTemporary {
                                temp,
                                declaration: true,
                                ref_count: orphan.reads.len() as i32,
                                suffix: "recovered".to_string(),
                            },
                            src,
                            ls,
                            item::prec::ASSIGNMENT,
                            Some(initializer),
                        );
                        declared.insert(temp);
                        index += 1;
                        continue;
                    }
                }
            }
        }
        process_nested_lists(&item, &mut |sub| {
            declare_orphan_temporary_statements(sub, orphans, declared)
        });
        index += 1;
    }
}

fn inline_orphan_temporary_reads(list: &mut [It], inline: &HashMap<i32, It>) {
    let mut pending = list.to_vec();
    let mut seen = HashSet::new();
    while let Some(current) = pending.pop() {
        if !seen.insert(Rc::as_ptr(&current) as usize) {
            continue;
        }
        let replacement = {
            let borrowed = current.borrow();
            match borrowed.k {
                K::Temporary { temp } | K::Duplicate { temp } | K::DuplicateSource { temp, .. }
                    if inline.contains_key(&temp) =>
                {
                    inline
                        .get(&temp)
                        .cloned()
                        .filter(|value| !Rc::ptr_eq(value, &current))
                }
                _ => None,
            }
        };
        if let Some(value) = replacement {
            let precedence = value.borrow().precedence;
            let mut borrowed = current.borrow_mut();
            borrowed.k = K::Push { as_comment: false };
            borrowed.value = Some(value);
            borrowed.precedence = precedence;
        }
        let mut children = super::behav::sub_items(&current);
        if let Some(value) = current.borrow().value.clone() {
            if children.iter().all(|child| !Rc::ptr_eq(child, &value)) {
                children.push(value);
            }
        }
        pending.extend(children);
    }
}

fn remove_store_activation_items(items: &mut Vec<It>) {
    items.retain(|item| !matches!(item.borrow().k, K::StoreNewActivation { .. }));
    for item in items.iter() {
        process_nested_lists(item, &mut |sub| remove_store_activation_items(sub));
    }
}

/// FFDec's `AVM2Code.injectDeclarations` declares registers at their first
/// assignment. Registers are function-scoped in AS3, so a depth-first walk can
/// retain declaration state across nested branches and loops.
fn inject_root_local_declarations(
    abc: &swfdec_abc::Abc,
    body: &swfdec_abc::model::MethodBody,
    insns: &[crate::insn::Insn],
    items: &mut Vec<It>,
    enumeration_iterators: &[It],
) {
    let method = abc.methods.get(body.method as usize);
    // NEED_ARGUMENTS / NEED_REST reserve the register after formal parameters.
    let min_reg = method.map_or(1, |m| m.params.len() as i32 + 1 + i32::from(m.flags & 5 != 0));
    let mut declared = HashSet::new();
    inject_local_declarations_in_list(items, min_reg, &mut declared);
    unite_local_declaration_types(items);
    let mut root_declared = HashSet::new();
    for item in items.iter() {
        if let K::Declaration { assignment, .. } = &item.borrow().k {
            if let K::SetLocal { reg, .. } = &assignment.borrow().k {
                root_declared.insert(*reg);
            }
        }
    }
    let mut declarations =
        unused_prologue_local_declarations(abc, insns, min_reg, body.local_count as i32, &root_declared);
    declarations.extend(enumeration_iterators.iter().filter_map(|iterator| {
        let iterator = iterator.borrow();
        let K::LocalReg { reg, ty, .. } = &iterator.k else {
            return None;
        };
        if *reg < min_reg || !declared.insert(*reg) {
            return None;
        }
        let ty = ty.clone().unwrap_or_else(super::behav::unbounded);
        let object_default = super::behav::type_equals(&ty, &super::behav::type_object());
        let assignment = item::mk(
            K::SetLocal {
                reg: *reg,
                declaration: None,
                compound_value: None,
                compound_operator: None,
                ty: Some(ty.clone()),
                hide_value: !object_default,
                caused_by_dup: false,
                directly_caused_by_dup: false,
            },
            None,
            None,
            item::prec::ASSIGNMENT,
            object_default.then(|| item::mk(K::Null, None, None, item::prec::PRIMARY, None)),
        );
        Some(item::mk(
            K::Declaration {
                assignment,
                ty: Some(ty),
                type_is_null: object_default,
                type_is_undefined: false,
                type_is_numeric_default: false,
                show_value: object_default,
            },
            None,
            None,
            item::prec::ASSIGNMENT,
            None,
        ))
    }));
    items.splice(..0, declarations);
}

fn unused_prologue_local_declarations(
    abc: &Abc,
    insns: &[crate::insn::Insn],
    min_reg: i32,
    local_count: i32,
    declared: &HashSet<i32>,
) -> Vec<It> {
    fn local_register(insn: &crate::insn::Insn) -> Option<i32> {
        if insn.name == "setlocal" {
            return insn.values.first().copied().map(|reg| reg as i32);
        }
        insn.name.strip_prefix("setlocal")?.parse().ok()
    }

    fn default_literal(insn: &crate::insn::Insn) -> Option<(It, It)> {
        let (kind, ty) = match insn.name {
            "pushnull" => (K::Null, super::behav::unbounded()),
            "pushundefined" => (K::Undefined, super::behav::unbounded()),
            "pushfalse" => (K::False, super::behav::type_boolean()),
            "pushtrue" => (K::True, super::behav::type_boolean()),
            "pushnan" => (K::Nan, super::behav::type_number()),
            "pushbyte" | "pushshort" => (
                K::Int(insn.values.first().copied()? as i32),
                super::behav::type_int(),
            ),
            _ => return None,
        };
        Some((
            item::mk(kind, Some(insn.offset), None, item::prec::PRIMARY, None),
            ty,
        ))
    }

    fn conversion_type(abc: &Abc, insn: &crate::insn::Insn, value: &It) -> Option<It> {
        match insn.name {
            // coerce carries an ABC multiname, unlike the primitive opcodes.
            // Restrict recovery to a null literal and resolvable reference
            // types: a real conversion of a non-null value cannot be removed.
            "coerce" if matches!(value.borrow().k, K::Null) => {
                let index = u32::try_from(*insn.values.first()?).ok()?;
                let mn = (index != 0).then(|| abc.pool.multiname(index)).flatten()?;
                use swfdec_abc::model::mn_kind::{QNAME, TYPENAME};
                if !matches!(mn.kind, QNAME | TYPENAME) {
                    return None;
                }
                let chain = Names::new(abc).get_name_with_ns(index, false);
                let raw = chain.to_raw();
                if raw.is_empty() || matches!(raw.as_str(),
                    "*" | "int" | "uint" | "Number" | "Boolean" | "float" | "float4") {
                    return None;
                }
                Some(super::behav::type_of_chain(chain))
            }
            "coerce_s" | "convert_s" => Some(super::behav::type_string()),
            "coerce_i" | "convert_i" => Some(super::behav::type_int()),
            "coerce_u" | "convert_u" => Some(super::behav::type_uint()),
            "coerce_d" | "convert_d" => Some(super::behav::type_number()),
            "coerce_b" | "convert_b" => Some(super::behav::type_boolean()),
            "coerce_o" | "convert_o" => Some(super::behav::type_object()),
            "coerce_a" => Some(super::behav::unbounded()),
            _ => None,
        }
    }

    let mut index = if insns.first().is_some_and(|insn| insn.name == "getlocal0")
        && insns.get(1).is_some_and(|insn| insn.name == "pushscope")
    {
        2
    } else {
        return Vec::new();
    };
    let mut declarations = Vec::new();
    let mut emitted = declared.clone();
    while let Some(insn) = insns.get(index) {
        let Some((value, mut ty)) = default_literal(insn) else {
            break;
        };
        let mut store_index = index + 1;
        while let Some(conversion) = insns.get(store_index) {
            let Some(conversion_ty) = conversion_type(abc, conversion, &value) else {
                break;
            };
            ty = conversion_ty;
            store_index += 1;
        }
        let Some(store) = insns.get(store_index) else {
            break;
        };
        let Some(reg) = local_register(store) else {
            break;
        };
        if reg >= min_reg && reg < local_count && emitted.insert(reg) {
            let value_kind = value.borrow();
            let type_is_null = matches!(value_kind.k, K::Null);
            let type_is_undefined = matches!(value_kind.k, K::Undefined);
            let type_is_numeric_default = matches!(value_kind.k, K::Int(0) | K::Nan);
            drop(value_kind);
            let assignment = item::mk(
                K::SetLocal {
                    reg,
                    declaration: None,
                    compound_value: None,
                    compound_operator: None,
                    ty: Some(ty.clone()),
                    hide_value: false,
                    caused_by_dup: false,
                    directly_caused_by_dup: false,
                },
                Some(store.offset),
                None,
                item::prec::ASSIGNMENT,
                Some(value),
            );
            declarations.push(item::mk(
                K::Declaration {
                    assignment,
                    ty: Some(ty),
                    type_is_null,
                    type_is_undefined,
                    type_is_numeric_default,
                    show_value: true,
                },
                None,
                None,
                item::prec::ASSIGNMENT,
                None,
            ));
        }
        index = store_index + 1;
    }
    declarations
}

fn inject_local_declarations_in_list(
    items: &mut Vec<It>,
    min_reg: i32,
    declared: &mut HashSet<i32>,
) {
    let mut output = Vec::with_capacity(items.len());
    for mut current in std::mem::take(items) {
        let item = &mut current;
        let declaration = {
            let borrowed = item.borrow();
            match &borrowed.k {
                K::Declaration { assignment, .. } => {
                    if let K::SetLocal { reg, .. } = &assignment.borrow().k {
                        declared.insert(*reg);
                    }
                    None
                }
                K::SetLocal {
                    reg, hide_value, ..
                } if !*hide_value
                    && borrowed.value.is_some()
                    && *reg >= min_reg
                    && declared.insert(*reg) =>
                {
                    let value = borrowed.value.as_ref().unwrap();
                    let value_kind = value.borrow();
                    let is_null = matches!(value_kind.k, K::Null);
                    let is_undefined = matches!(value_kind.k, K::Undefined);
                    let is_numeric_default = matches!(value_kind.k, K::Int(0) | K::Nan);
                    let ty = if is_null || is_undefined {
                        super::behav::unbounded()
                    } else {
                        super::behav::return_type(value)
                    };
                    Some((ty, is_null, is_undefined, is_numeric_default))
                }
                _ => None,
            }
        };
        if let Some((ty, type_is_null, type_is_undefined, type_is_numeric_default)) = declaration {
            let assignment = item.clone();
            *item = item::mk(
                K::Declaration {
                    assignment,
                    ty: Some(ty),
                    type_is_null,
                    type_is_undefined,
                    type_is_numeric_default,
                    show_value: true,
                },
                None,
                None,
                item::prec::ASSIGNMENT,
                None,
            );
        }
        // AVM2Code.injectDeclarations visits expressions on this line before
        // entering statement blocks. An assignment in a comma expression,
        // predicate or ternary must stay conditional. Declare only its name
        // here, sharing the assignment for type inference.
        let mut expressions = match &item.borrow().k {
            K::If { expression, .. } => vec![expression.clone()],
            K::While { expression, .. } | K::DoWhile { expression, .. }
            | K::UniversalLoop { expression, .. } => expression.clone(),
            K::For { first_commands, expression, final_commands, .. } => {
                first_commands.iter().chain(expression).chain(final_commands).cloned().collect()
            }
            K::ForEachIn { collection, .. } | K::ForIn { collection, .. } => vec![collection.clone()],
            K::Switch { switched_object, case_values, .. } => {
                switched_object.iter().chain(case_values).cloned().collect()
            }
            K::Try { .. } | K::Block { .. } => Vec::new(),
            _ => super::behav::sub_items(item),
        };
        expressions.reverse();
        let mut seen = HashSet::new();
        while let Some(expression) = expressions.pop() {
            if !seen.insert(Rc::as_ptr(&expression)) || matches!(expression.borrow().k, K::NewFunction { .. }) {
                continue;
            }
            if let K::SetLocal { reg, hide_value: false, .. } = expression.borrow().k {
                if reg >= min_reg && !declared.contains(&reg) && expression.borrow().value.is_some() {
                    if let Some(info) = local_reg_assignment_type(&expression) {
                        declared.insert(reg);
                        output.push(item::mk(
                            K::Declaration {
                                assignment: expression.clone(),
                                ty: Some(info.ty),
                                type_is_null: info.is_null,
                                type_is_undefined: info.is_undefined,
                                type_is_numeric_default: info.is_numeric_default,
                                show_value: false,
                            },
                            None, None, item::prec::ASSIGNMENT, None,
                        ));
                    }
                }
            }
            expressions.extend(super::behav::sub_items(&expression).into_iter().rev());
        }
        process_nested_lists(item, &mut |sub| {
            inject_local_declarations_in_list(sub, min_reg, declared)
        });
        output.push(current);
    }
    *items = output;
}

#[derive(Clone)]
struct LocalRegTypeFlow {
    ty: It,
    is_null: bool,
    is_undefined: bool,
    is_numeric_default: bool,
}

struct LocalRegAssignmentType {
    reg: i32,
    ty: It,
    is_null: bool,
    is_undefined: bool,
    is_numeric_default: bool,
    is_coerced: bool,
}

/// Mirrors `AVM2Code.handleDeclareReg` and `uniteLocalsDeclarationTypes` for
/// register type tracking. The declaration is inferred at its first write,
/// then later local increments, decrements, and assignments can widen it.
fn unite_local_declaration_types(items: &[It]) {
    fn visit(item: &It, flows: &mut HashMap<i32, LocalRegTypeFlow>, seen: &mut HashSet<usize>) {
        let address = Rc::as_ptr(item) as usize;
        if !seen.insert(address) {
            return;
        }

        let declaration_seed = {
            let borrowed = item.borrow();
            if let K::Declaration {
                assignment,
                ty,
                type_is_null,
                type_is_undefined,
                type_is_numeric_default,
                ..
            } = &borrowed.k
            {
                let reg = match &assignment.borrow().k {
                    K::SetLocal { reg, .. } => Some(*reg),
                    _ => None,
                };
                reg.zip(ty.clone()).map(|(reg, ty)| {
                    (
                        reg,
                        LocalRegTypeFlow {
                            ty,
                            is_null: *type_is_null,
                            is_undefined: *type_is_undefined,
                            is_numeric_default: *type_is_numeric_default,
                        },
                    )
                })
            } else {
                None
            }
        };
        if let Some((reg, flow)) = declaration_seed {
            flows.entry(reg).or_insert(flow);
        }

        // A literal integer seed alone does not justify a numeric AS3
        // declaration when the bytecode explicitly compares it to null.
        if let K::BinaryOp { op: BinOp::Eq | BinOp::Neq, left, right, .. } = &item.borrow().k {
            if let (K::LocalReg { reg, .. }, K::Null) = (&left.borrow().k, &right.borrow().k) {
                if let Some(flow) = flows.get_mut(reg) {
                    if super::behav::type_equals(&flow.ty, &super::behav::type_int()) {
                        flow.ty = super::behav::type_named("*");
                    }
                }
            }
        }

        // nextname / nextvalue assignments are consumed during for-in
        // reconstruction. Their coercion still types a preceding null seed.
        if let K::ForIn { iterator, .. } | K::ForEachIn { iterator, .. } = &item.borrow().k {
            if let K::LocalReg { reg, ty: Some(ty), .. } = &iterator.borrow().k {
                if let Some(flow) = flows.get_mut(reg) {
                    if (flow.is_null || flow.is_undefined)
                        && !super::behav::type_equals(ty, &super::behav::type_null())
                    {
                        flow.ty = ty.clone();
                        flow.is_null = false;
                        flow.is_undefined = false;
                    }
                }
            }
        }

        if let Some(assignment) = local_reg_assignment_type(item) {
            if let Some(flow) = flows.get_mut(&assignment.reg) {
                update_local_reg_type_flow(flow, &assignment);
            }
        }

        if matches!(item.borrow().k, K::NewFunction { .. }) {
            return;
        }
        for child in super::behav::sub_items(item) {
            visit(&child, flows, seen);
        }
    }

    let mut flows = HashMap::new();
    let mut seen = HashSet::new();
    for item in items {
        visit(item, &mut flows, &mut seen);
    }
    if flows.is_empty() {
        return;
    }

    fn apply(item: &It, flows: &HashMap<i32, LocalRegTypeFlow>, seen: &mut HashSet<usize>) {
        let address = Rc::as_ptr(item) as usize;
        if !seen.insert(address) {
            return;
        }

        {
            let mut borrowed = item.borrow_mut();
            match &mut borrowed.k {
                K::Declaration {
                    assignment,
                    ty,
                    type_is_null,
                    type_is_undefined,
                    type_is_numeric_default,
                    ..
                } => {
                    let reg = match &assignment.borrow().k {
                        K::SetLocal { reg, .. } => Some(*reg),
                        _ => None,
                    };
                    if let Some(flow) = reg.and_then(|reg| flows.get(&reg)) {
                        *ty = Some(flow.ty.clone());
                        *type_is_null = flow.is_null;
                        *type_is_undefined = flow.is_undefined;
                        *type_is_numeric_default = flow.is_numeric_default;
                    }
                }
                K::SetLocal { reg, ty, .. } | K::LocalReg { reg, ty, .. } => {
                    if let Some(flow) = flows.get(reg) {
                        *ty = Some(flow.ty.clone());
                    }
                }
                _ => {}
            }
        }

        if matches!(item.borrow().k, K::NewFunction { .. }) {
            return;
        }
        for child in super::behav::sub_items(item) {
            apply(&child, flows, seen);
        }
    }

    let mut seen = HashSet::new();
    for item in items {
        apply(item, &flows, &mut seen);
    }
}

fn local_reg_assignment_type(item: &It) -> Option<LocalRegAssignmentType> {
    let (reg, ty, assigned_value, is_local_write) = {
        let borrowed = item.borrow();
        match &borrowed.k {
            K::SetLocal { reg, ty, .. } => (*reg, ty.clone(), borrowed.value.clone(), true),
            K::IncLocal { reg, ty } | K::DecLocal { reg, ty } => (*reg, ty.clone(), None, true),
            K::PostIncrement { object, ty } | K::PostDecrement { object, ty } => {
                let reg = match object.borrow().k {
                    K::LocalReg { reg, .. } => reg,
                    _ => return None,
                };
                (reg, ty.clone(), None, true)
            }
            K::UnaryOp {
                op: super::item::UnOp::PreIncrement | super::item::UnOp::PreDecrement,
                ty,
            } => {
                let value = borrowed.value.clone()?;
                let reg = match value.borrow().k {
                    K::LocalReg { reg, .. } => reg,
                    _ => return None,
                };
                (reg, ty.clone(), None, true)
            }
            _ => return None,
        }
    };
    if !is_local_write {
        return None;
    }

    let (ty, is_null, is_undefined, is_numeric_default, is_coerced) =
        if let Some(value) = assigned_value {
            let value_kind = value.borrow();
            let is_null = matches!(value_kind.k, K::Null);
            let is_undefined = matches!(value_kind.k, K::Undefined);
            let is_numeric_default = matches!(value_kind.k, K::Int(0) | K::Nan);
            let is_coerced = matches!(
                value_kind.k,
                K::Convert { .. } | K::Coerce { .. } | K::LocalReg { .. } | K::GetSlot { .. }
            );
            let ty = ty.unwrap_or_else(|| {
                if is_null || is_undefined {
                    super::behav::unbounded()
                } else {
                    super::behav::return_type(&value)
                }
            });
            drop(value_kind);
            (ty, is_null, is_undefined, is_numeric_default, is_coerced)
        } else {
            (
                ty.unwrap_or_else(|| super::behav::return_type(item)),
                false,
                false,
                false,
                false,
            )
        };

    // The null expression has a distinct type for coercion, but "null"
    // is not an AS3 annotation. Keep the seed open for later assignments.
    let is_null = is_null || super::behav::type_equals(&ty, &super::behav::type_null());
    let ty = if is_null || is_undefined { super::behav::unbounded() } else { ty };
    Some(LocalRegAssignmentType {
        reg,
        ty,
        is_null,
        is_undefined,
        is_numeric_default,
        is_coerced,
    })
}

fn update_local_reg_type_flow(flow: &mut LocalRegTypeFlow, assignment: &LocalRegAssignmentType) {
    if flow.is_numeric_default && !assignment.is_numeric_default {
        flow.is_numeric_default = false;
        if assignment.is_coerced
            && (super::behav::type_equals(&assignment.ty, &super::behav::type_int())
                || super::behav::type_equals(&assignment.ty, &super::behav::type_uint())
                || super::behav::type_equals(&assignment.ty, &super::behav::type_number()))
        {
            flow.ty = assignment.ty.clone();
        }
    }

    if flow.is_undefined {
        if !assignment.is_undefined {
            flow.is_undefined = false;
            flow.ty = if assignment.is_coerced {
                assignment.ty.clone()
            } else {
                super::behav::unbounded()
            };
        }
    } else if flow.is_null {
        flow.ty = assignment.ty.clone();
        flow.is_null = assignment.is_null;
    } else if is_unbounded_local_type(&flow.ty) {
        // An untyped register remains untyped after later writes.
    } else if !super::behav::type_equals(&flow.ty, &assignment.ty) {
        flow.ty = super::behav::unbounded();
    }
}

fn is_unbounded_local_type(ty: &It) -> bool {
    matches!(ty.borrow().k, K::UnboundedType)
        || super::behav::type_equals(ty, &super::behav::type_unknown())
}

// nextvalue; coerce T; dup; setlocal r leaves the coerced iterator on
// the stack as a receiver. A store/reload expresses the same stack state
// without hiding nextvalue behind a temporary when recognizing for each.
fn normalize_coerced_iterators(code: &mut std::borrow::Cow<'_, [crate::insn::Insn]>) {
    for ip in 0..code.len().saturating_sub(3) {
        let w = &code[ip..ip + 4];
        if w[0].name != "nextvalue" || w[1].name != "coerce" || w[2].name != "dup"
            || w[3].name != "setlocal" || w[3].values == [0] { continue; }
        if code.iter().any(|op| op.targets.iter().any(|&target|
            w[0].offset < target && target <= w[3].offset)) { continue; }
        let reg = w[3].values.clone();
        let view = code.to_mut();
        view[ip + 2].op = 0x63;
        view[ip + 2].name = "setlocal";
        view[ip + 2].values = reg;
        view[ip + 3].op = 0x62;
        view[ip + 3].name = "getlocal";
    }
}

// AIR places a shared return block before the strict switch tests.
// Move it after the tests in the graph view so the backward edges are
// not mistaken for additional loops nested inside hasnext2.
fn normalize_enumeration_returns(code: &mut std::borrow::Cow<'_, [crate::insn::Insn]>) {
    for start in 1..code.len() {
        if code[start].name != "jump" || code[start - 1].name != "setlocal" { continue; }
        let Some(selector) = local_write(&code[start - 1]) else { continue };
        let Some(target) = code[start].target() else { continue };
        let mut pos = start + 1;
        while code.get(pos).is_some_and(|i| i.name == "label") { pos += 1; }
        let count = pos - start - 1;
        if count < 2 || pos + 2 + count * 3 >= code.len() { continue; }
        let labels = &code[start + 1..pos];
        let mut it = (pos..code.len()).filter(|&i| code[i].name != "debugline");
        let Some(read) = it.next() else { continue };
        let Some(ret) = it.next() else { continue };
        if local_read(&code[read]).is_none() || code[ret].name != "returnvalue" { continue; }
        let tests: Vec<_> = it.by_ref().take(count * 3).collect();
        let Some(end) = it.next() else { continue };
        if code[end].name != "hasnext2" || code[tests[0]].offset != target
            || !tests.chunks_exact(3).zip(labels).all(|(t, label)| {
                matches!(code[t[0]].name, "pushbyte" | "pushshort" | "pushint" | "pushstring")
                    && local_read(&code[t[1]]) == Some(selector)
                    && code[t[2]].name == "ifstricteq" && code[t[2]].target() == Some(label.offset)
            }) { continue; }
        let latch = code[end].offset;
        if code[..start].iter().chain(&code[end..]).any(|i| i.targets.iter()
            .any(|&t| code[start].offset < t && t < latch)) { continue; }
        // A strict comparison against a literal has no side effects.
        // Combine the tests into one condition and keep a single return.
        let mut reordered = Vec::new();
        for (n, t) in tests.chunks_exact(3).enumerate() {
            reordered.extend([code[t[0]].clone(), code[t[1]].clone()]);
            let mut cmp = code[t[2]].clone();
            cmp.name = "strictequals";
            cmp.op = 0xac;
            cmp.targets.clear();
            cmp.values.clear();
            reordered.push(cmp.clone());
            if n > 0 {
                cmp.name = "case_or";
                cmp.op = 2;
                reordered.push(cmp);
            }
        }
        let mut branch = code[start].clone();
        branch.name = "iffalse";
        branch.op = 0x12;
        branch.targets = vec![latch];
        branch.values = vec![latch as i64 - code[end - 3].next as i64];
        reordered.extend([branch, code[read].clone(), code[ret].clone()]);
        let first = end - reordered.len();
        let view = code.to_mut();
        for i in &mut view[start..first] {
            i.name = "nop";
            i.op = 2;
            i.values.clear();
            i.targets.clear();
        }
        for (i, mut op) in reordered.into_iter().enumerate() {
            let slot = &mut view[first + i];
            op.offset = slot.offset;
            op.next = slot.next;
            *slot = op;
        }
    }
}

// ASC keeps an uncoerced copy of the RHS only for the null test.
// Reference coercion preserves null and object identity, so the typed
// assignment itself can supply the comparison, evaluated exactly once.
fn normalize_assignment_tests(abc: &Abc, code: &mut std::borrow::Cow<'_, [crate::insn::Insn]>) {
    let mut entries = None;
    for ip in 0..code.len().saturating_sub(7) {
        let w = &code[ip..];
        if w[0].name != "dup" || w[1].name != "setlocal" || w[2].name != "coerce"
            || w[3].name != "setlocal" || w[4].name != "getlocal" || w[5].name != "kill"
            || w[6].name != "pushnull" || w[7].name != "equals"
            || w[1].values != w[4].values || w[1].values != w[5].values
            || w[1].values == w[3].values || w[1].values == [0] || w[3].values == [0]
        {
            continue;
        }
        let ty = w[2].values[0] as u32;
        if !abc.pool.multiname(ty).is_some_and(|m| m.kind == swfdec_abc::model::mn_kind::QNAME
            && abc.pool.namespace(m.ns).is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PACKAGE
                && abc.pool.string(ns.name).is_some_and(|s| !s.is_empty())))
        {
            continue;
        }
        let targets = entries.get_or_insert_with(|| code.iter()
            .flat_map(|ins| ins.targets.iter().copied()).collect::<HashSet<_>>());
        if w[1..8].iter().any(|ins| targets.contains(&ins.offset)) { continue; }
        let w = &mut code.to_mut()[ip..];
        for pos in [0, 1, 4, 5] {
            w[pos].name = "nop";
            w[pos].op = 0x02;
            w[pos].values.clear();
        }
        w[3].name = "assignment_test";
    }
}

/// Restore ASC prefix and postfix property updates before splitting short circuit
/// expressions. Both scratch registers must be killed and the same fixed
/// property must be read and written through the saved receiver.
fn normalize_property_updates(abc: &Abc, code: &mut std::borrow::Cow<'_, [crate::insn::Insn]>) {
    fn local(i: &crate::insn::Insn, prefix: &str) -> Option<i64> {
        match i.name.strip_prefix(prefix)? {
            "" => i.values.first().copied(),
            n => n.parse().ok(),
        }
    }
    let mut edits = Vec::new();
    for (ip, w) in code.windows(12).enumerate() {
        if w[0].name != "getlocal0"
            || w[1].name != "dup"
            || w[3].name != "getproperty"
            || !matches!((w[4].name, w[5].name),
                ("decrement_i" | "increment_i", "dup") | ("dup", "decrement_i" | "increment_i"))
            || w[9].name != "setproperty"
            || w[9].values != w[3].values
            || w[10].name != "kill"
            || w[11].name != "kill"
        {
            continue;
        }
        let (Some(base), Some(value)) = (local(&w[2], "setlocal"), local(&w[6], "setlocal")) else {
            continue;
        };
        if value == base
            || value == 0
            || base == 0
            || local(&w[7], "getlocal") != Some(base)
            || local(&w[8], "getlocal") != Some(value)
            || w[10].values != [value]
            || w[11].values != [base]
        {
            continue;
        }
        let Some(mn) = abc.pool.multiname(w[3].values[0] as u32) else {
            continue;
        };
        if mn.kind != swfdec_abc::model::mn_kind::QNAME {
            continue;
        }
        edits.push(ip);
    }
    if edits.is_empty() {
        return;
    }
    let entries: HashSet<_> = code
        .iter()
        .flat_map(|i| i.targets.iter().copied())
        .collect();
    for ip in edits {
        if code[ip + 1..ip + 12]
            .iter()
            .any(|i| entries.contains(&i.offset))
        {
            continue;
        }
        let c = code.to_mut();
        // Dup before the update preserves the old value, after it the new one.
        let update = match (c[ip + 4].name, c[ip + 5].name) {
            ("dup", "increment_i") => "postfix_increment",
            ("dup", "decrement_i") => "postfix_decrement",
            ("increment_i", _) => "prefix_increment",
            _ => "prefix_decrement",
        };
        for j in [1, 2, 5, 6, 7, 8, 9, 10, 11] {
            c[ip + j].name = "nop";
            c[ip + j].op = 2;
            c[ip + j].values.clear();
        }
        c[ip + 4].name = update;
    }
}

/// A dynamic method call can cache its local receiver in a scratch
/// register only to read it immediately as the call's this argument.
/// Reload the caller local instead of referring to the killed scratch register.
fn normalize_call_receivers(abc: &Abc, code: &mut std::borrow::Cow<'_, [crate::insn::Insn]>) {
    let mut sites = Vec::new();
    for (ip, w) in code.windows(8).enumerate() {
        if w[1].name != "dup"
            || !w[0].name.starts_with("getlocal")
            || w[2].name != "setlocal"
            || w[3].name != "pushstring"
            || w[4].name != "getproperty"
            || w[5].name != "getlocal"
            || w[6].name != "call"
            || w[6].values != [0]
            || w[7].name != "kill"
            || w[2].values != w[5].values
            || w[2].values != w[7].values
            || w[0].values == w[2].values
            || w[2].values.first().is_none_or(|r| *r <= 3)
        {
            continue;
        }
        if abc
            .pool
            .multiname(w[4].values[0] as u32)
            .is_some_and(|mn| mn.kind == swfdec_abc::model::mn_kind::MULTINAMEL)
        {
            sites.push(ip);
        }
    }
    if sites.is_empty() {
        return;
    }
    let entries: HashSet<_> = code
        .iter()
        .flat_map(|i| i.targets.iter().copied())
        .collect();
    for ip in sites {
        if code[ip + 1..=ip + 7]
            .iter()
            .any(|i| entries.contains(&i.offset))
        {
            continue;
        }
        let c = code.to_mut();
        for pos in [ip + 1, ip + 2] {
            c[pos].name = "nop";
            c[pos].op = 2;
            c[pos].values.clear();
        }
        c[ip + 5].name = c[ip].name;
        c[ip + 5].op = c[ip].op;
        c[ip + 5].values = c[ip].values.clone();
    }
}

#[test]
fn namespace_call_requires_matching_receiver_and_single_entry() {
    use swfdec_abc::model::{mn_kind, Multiname};
    let mut abc = Abc::default();
    abc.pool.multinames.push(Multiname {
        kind: mn_kind::RTQNAME, name: 1, ns: 0, ns_set: 0, qname: 0, params: vec![],
    });
    let mut insns = crate::insn::decode_insns(&[
        0x60, 2, 0x80, 3, 0x5d, 1, 0x2a, 0xd6, 0x60, 2, 0x80, 3, 0x66, 1,
        0xd2, 0x41, 0, 0x29, 0x08, 2, 0x47,
    ]).unwrap();
    let normalize = |input: &[crate::insn::Insn]| {
        let mut code = std::borrow::Cow::Borrowed(input);
        normalize_namespace_calls(&abc, &mut code);
        code[7].name
    };
    assert_eq!(normalize(&insns), "callproperty");
    insns[8].name = "getlocal3";
    assert_eq!(normalize(&insns), "getproperty");
    insns[8].name = "getlocal2";
    let target = insns[5].offset;
    insns[12].targets.push(target);
    assert_eq!(normalize(&insns), "getproperty");
}

// ASC saves the scope receiver for a runtime-qualified call in a
// temporary. Keep both namespace loads, but let callproperty consume
// the original findpropstrict receiver instead of printing the temporary.
fn normalize_namespace_calls(abc: &Abc, code: &mut std::borrow::Cow<'_, [crate::insn::Insn]>) {
    use swfdec_abc::model::mn_kind;
    let register = |ins: &crate::insn::Insn, prefix: &str| -> Option<i64> {
        match ins.name.strip_prefix(prefix)? {
            "" => ins.values.first().copied(),
            suffix => suffix.parse().ok(),
        }
    };
    let mut entries = None;
    for i in 0..code.len().saturating_sub(10) {
        let w = &code[i..];
        if w[2].name != "findpropstrict" || w[3].name != "dup"
            || w[0].name != "getlex" || w[1].name != "coerce"
            || w[5].name != "getlex" || w[5].values != w[0].values
            || w[6].name != "coerce" || w[6].values != w[1].values
            || w[7].name != "getproperty" || w[7].values != w[2].values
            || w[9].name != "call" || w[9].values != [0]
            || !abc.pool.multiname(w[2].values[0] as u32).is_some_and(|m| m.kind == mn_kind::RTQNAME)
        {
            continue;
        }
        let Some(reg) = register(&w[4], "setlocal") else { continue };
        let end = if w[10].name == "pop" { 11 } else { 10 };
        if reg <= 0 || register(&w[8], "getlocal") != Some(reg)
            || !w.get(end).is_some_and(|ins| ins.name == "kill" && ins.values == [reg])
        {
            continue;
        }
        let targets = entries.get_or_insert_with(|| code.iter()
            .flat_map(|ins| ins.targets.iter().copied()).collect::<HashSet<_>>());
        if w[1..=end].iter().any(|ins| targets.contains(&ins.offset)) {
            continue;
        }
        let w = &mut code.to_mut()[i..];
        for pos in [3, 4, 8, 9] {
            w[pos].name = "nop";
            w[pos].op = 0x02;
            w[pos].values.clear();
        }
        w[7].name = "callproperty";
        w[7].op = 0x46;
        w[7].values.push(0);
    }
}

/// ASC emits "pushtrue; iftrue header" for some while(true) latches.
/// Preserve byte offsets for debug/exception tables. If any other edge
/// enters the test directly the pushed literal cannot prove the branch.
fn normalize_literal_latches(
    code: &mut std::borrow::Cow<'_, [crate::insn::Insn]>,
    exceptions: &[swfdec_abc::model::ExceptionInfo],
) {
    let candidates: Vec<_> = code.windows(2).enumerate().filter_map(|(i, pair)| {
        let [value, branch] = pair else { return None };
        (matches!((value.name, branch.name), ("pushtrue", "iftrue") | ("pushfalse", "iffalse"))
            && branch.target().is_some_and(|dest| dest < value.offset))
            .then_some(i)
    }).collect();
    if candidates.is_empty() { return; }
    let entries: HashSet<_> = code.iter().flat_map(|i| i.targets.iter().copied())
        .chain(exceptions.iter().map(|e| e.target as usize)).collect();
    for i in candidates {
        if entries.contains(&code[i + 1].offset) { continue; }
        let code = code.to_mut();
        code[i].op = 0x02;
        code[i].name = "nop";
        code[i + 1].op = 0x10;
        code[i + 1].name = "jump";
    }
}

#[allow(clippy::too_many_arguments)]
fn decompile_body_pass(
    abc: &swfdec_abc::Abc,
    body: &swfdec_abc::model::MethodBody,
    body_index: usize,
    insns: &[crate::insn::Insn],
    path: &str,
    context: &MethodContext,
    second_pass: Option<&SecondPassData>,
) -> Result<GraphPassResult, String> {
    let (mut prepared, handlers) = finally::prepare(insns, &body.exceptions)?;
    if body.exceptions.is_empty() {
        normalize_namespace_calls(abc, &mut prepared);
        normalize_call_receivers(abc, &mut prepared);
        normalize_property_updates(abc, &mut prepared);
        normalize_assignment_tests(abc, &mut prepared);
        normalize_enumeration_returns(&mut prepared);
        normalize_coerced_iterators(&mut prepared);
    }
    xml_filter::normalize(abc, &mut prepared, &body.exceptions);
    normalize_literal_latches(&mut prepared, &body.exceptions);
    let insns = prepared.as_ref();
    let index: std::collections::HashMap<usize, usize> = insns
        .iter()
        .enumerate()
        .map(|(i, ins)| (ins.offset, i))
        .collect();
    let offsets: Vec<usize> = insns.iter().map(|ins| ins.offset).collect();
    let exs: Vec<super::part::ExRange> = body
        .exceptions
        .iter()
        .map(|e| (e.start as usize, e.end as usize, e.target as usize))
        .collect();
    let mut g = super::part::make_body_graph(insns, &exs);
    if insns.is_empty() {
        return Ok(GraphPassResult {
            items: Vec::new(),
            second_pass_data: SecondPassData::default(),
        });
    }
    let mut all_parts = g.populate_parts(&g.heads);
    let mut throw_states = get_throw_states(
        &mut g,
        insns,
        abc,
        body,
        body.init_scope_depth as i32,
        &mut all_parts,
        &index,
        &offsets,
    );
    let forwarded: HashSet<usize> = handlers.iter().enumerate()
        .filter_map(|(id, k)| matches!(k, Handler::Rethrow | Handler::EmptyFinally).then_some(id))
        .collect();
    throw_states.retain(|s| !forwarded.contains(&(s.exception_id as usize)));
    let head_keys: Vec<PKey> = g
        .heads
        .iter()
        .flatten()
        .map(|&pi| part_key(&g.parts[pi]))
        .collect();
    if head_keys.is_empty() {
        return Err("no entry head".to_string());
    }
    let mut loops: Vec<LoopData> = Vec::new();
    let switch_cases = second_pass.map_or(&[][..], |data| data.switch_cases.as_slice());
    let switch_breaks = second_pass.map_or(&[][..], |data| data.switch_breaks.as_slice());
    detect_loops(
        &mut g,
        &head_keys,
        &mut loops,
        &throw_states,
        &all_parts,
        switch_cases,
        switch_breaks,
        second_pass.is_some(),
    );
    // The shared cleanup block also dominates the back edge when a
    // try/finally ends a loop. It belongs to the exception region, not
    // the loop update. Extracting it as a pre-continue would leave only
    // a synthetic continue in finally and lose cleanup on throw.
    for lp in &mut loops {
        if let Some((start, end)) = lp.pre_continue {
            if handlers.iter().any(|h| matches!(h, Handler::Finally { entry, .. }
                if (start..=end).contains(&(*entry as i64))))
            {
                lp.pre_continue = None;
            }
        }
    }
    let mut names = Names::new(abc);
    for t in &abc
        .scripts
        .iter()
        .flat_map(|s| &s.traits)
        .collect::<Vec<_>>()
    {
        if let Some(mn) = abc.pool.multiname(t.name) {
            if mn.kind == swfdec_abc::model::mn_kind::QNAME {
                if let Some(ns) = abc.pool.namespace(mn.ns) {
                    if ns.kind == swfdec_abc::model::ns_kind::NAMESPACE {
                        if let Some(uri) = abc.pool.string(ns.name) {
                            names
                                .ns_value_to_name
                                .insert(uri.to_string(), DottedChain_of(abc, t.name));
                        }
                    }
                }
            }
        }
    }
    let max_temp = Rc::new(RefCell::new(0i32));
    let method_index = body.method;
    let mut ctx = Ctx::new(
        abc,
        names,
        body,
        body_index,
        method_index,
        context.is_static,
        context.class_index,
        context.script_index,
        &context.local_reg_names,
        max_temp.clone(),
    );
    if !context.call_stack.is_empty() {
        ctx.call_stack.clone_from(&context.call_stack);
    }
    ctx.external_static_const_traits
        .clone_from(&context.external_static_const_traits);
    ctx.player_traits = context.player_traits.clone();
    ctx.scope_stack.clone_from(&context.scope_stack);
    ctx.local_scope_stack.clone_from(&context.local_scope_stack);
    let mut stack = Stack::new(max_temp.clone());
    let ret: Output = Rc::new(RefCell::new(Vec::new()));
    let out_items: Vec<It>;
    let mut env = GraphEnv {
        g: &g,
        insns,
        ctx: &mut ctx,
        found_gotos: Vec::new(),
        has_empty_stack_pops: false,
        gotos_used: false,
        entering_try: None,
        part_codes: HashMap::new(),
        part_code_pos: HashMap::new(),
        switch_cases: switch_cases.to_vec(),
        switch_breaks: switch_breaks.to_vec(),
        do_not_process_ifs: second_pass.is_none(),
        parsed_exceptions: forwarded,
        handlers,
    };
    let mut visited: HashSet<PKey> = HashSet::new();
    print_graph(
        &mut env,
        &mut visited,
        &mut stack,
        &all_parts,
        None,
        Some(head_keys[0]),
        Vec::new(),
        Vec::new(),
        &mut loops,
        &mut throw_states,
        &ret,
        path,
        0,
    )?;
    out_items = ret.borrow().clone();
    let second_pass_data = SecondPassData {
        switch_cases: env.switch_cases.clone(),
        switch_breaks: env.switch_breaks.clone(),
    };
    let has_empty_stack_pops = env.has_empty_stack_pops;
    drop(env);

    if second_pass.is_some() {
        let mut items = out_items;
        let mut gotos = collect_gotos(&items);
        // With no goto edges there is nothing to relocate. Resolving each
        // nested list handle by scanning the root would be quadratic even
        // for a flat sequence of unrelated if statements.
        if !gotos.is_empty() {
            process_if_gotos2(&mut items);
            process_if_gotos(&mut items, &mut gotos);
        }
        process_script_end(&mut items);
        let mut usages: HashMap<String, usize> = HashMap::new();
        for goto in &gotos {
            if let Some(name) = goto_name(goto) {
                *usages.entry(name).or_default() += 1;
            }
        }
        for goto in &gotos {
            if let Some(name) = goto_name(goto) {
                if usages.get(&name) == Some(&1) {
                    if let K::Goto { label_name, .. } = &mut goto.borrow_mut().k {
                        *label_name = None;
                    }
                }
            }
        }
        expand_gotos(&mut items);
        process_ifs(&mut items, true);
        propagate_breaks(&mut items);
        let branch_output: Output = Rc::new(RefCell::new(items));
        stack.finish_block(&branch_output, true);
        let mut items = branch_output.borrow().clone();
        if has_empty_stack_pops && contains_unresolved_pop(&items) {
            // AVM2Graph.canResolvePopsAfterExitIfs() returns true.
            resolve_pops_after_exit_ifs(&mut items);
        } else {
            promote_push_items_to_commands(&mut items);
        }
        // AVM2Code.toGraphTargetItems and AVM2Graph.finalProcess remove the
        // terminal returnvoid before the method or initializer is printed.
        if items
            .last()
            .is_some_and(|item| matches!(item.borrow().k, K::ReturnVoid))
        {
            items.pop();
        }
        promote_set_temporaries_to_locals(&mut items);
        // AVM2Graph.finalProcessAll performs switch-to-switch initialization
        // folding; it remains tied to switch synthesis and is handled with
        // the class/initializer work in P3.
        remove_unread_set_temporaries(&mut items);
        handle_set_temporary_declarations(&mut items);
        promote_set_temporaries_to_locals(&mut items);
        Ok(GraphPassResult {
            items,
            second_pass_data,
        })
    } else {
        Ok(GraphPassResult {
            items: out_items,
            second_pass_data,
        })
    }
}

fn DottedChain_of(abc: &swfdec_abc::Abc, name_index: u32) -> super::names::DottedChain {
    let name = abc.pool.string(name_index).unwrap_or("").to_string();
    super::names::DottedChain::parse_with_suffix(&name)
}

#[cfg(test)]
mod postprocess_tests {
    use super::*;

    fn terminal_try_return_test() -> (Abc, swfdec_abc::model::MethodBody) {
        use swfdec_abc::model::{ExceptionInfo, MethodBody, MethodInfo, Multiname};

        let mut abc = Abc::default();
        abc.pool.strings.push("Class".into());
        abc.pool.multinames.push(Multiname {
            kind: 7, name: 1, ns: 0, ns_set: 0, qname: 0, params: vec![],
        });
        abc.methods.push(MethodInfo {
            params: vec![], return_type: 1, name: 0, flags: 0, options: vec![], param_names: vec![],
        });
        // try: return null; handler: pop exception, return null; dead catch
        // cleanup: popscope, kill local 1, return null.
        let body = MethodBody {
            method: 0,
            max_stack: 1,
            local_count: 2,
            init_scope_depth: 0,
            max_scope_depth: 1,
            code: vec![0x20, 0x48, 0x29, 0x20, 0x48, 0x1d, 0x08, 0x01, 0x20, 0x48],
            exceptions: vec![ExceptionInfo { start: 0, end: 2, target: 2, type_index: 0, name_index: 0 }],
            traits: vec![],
        };
        (abc, body)
    }

    #[test]
    fn stack_spills_follow_edges_and_reject_mismatched_depths() {
        let (abc, mut body) = terminal_try_return_test();
        body.exceptions.clear();
        // Save a constant below a predicate. Both arms consume that value.
        let code =
            crate::insn::decode_insns(&[0x24, 7, 0xd1, 0x12, 3, 0, 0, 0x24, 1, 0xa0, 0x48]).unwrap();
        let (lowered, peak) = stack_spill::lower(&abc, &body, &code).unwrap();
        assert_eq!(peak, 2);
        let join = lowered
            .iter()
            .find(|i| i.name == "iffalse")
            .unwrap()
            .target()
            .unwrap();
        assert_eq!(lowered[join].name, "getlocal");
        assert_eq!(lowered[join].values, [2]);
        // A path that carries an additional value cannot share this join.
        let mismatch =
            crate::insn::decode_insns(&[0x24, 7, 0xd1, 0x12, 2, 0, 0, 0x24, 1, 0x48]).unwrap();
        assert!(stack_spill::lower(&abc, &body, &mismatch).is_none());
        let underflow = crate::insn::decode_insns(&[0x29, 0x47]).unwrap();
        assert!(stack_spill::lower(&abc, &body, &underflow).is_none());
    }

    #[test]
    fn xml_filter_checks_receiver_and_index_and_rejects_external_edges() {
        let (mut abc, _) = terminal_try_return_test();
        abc.pool.strings[0] = "XMLList".into();
        abc.pool.strings.push(String::new());
        abc.pool.multinames.push(swfdec_abc::model::Multiname {
            kind: 0x1b,
            name: 0,
            ns: 0,
            ns_set: 0,
            qname: 0,
            params: vec![],
        });
        // XMLList builder, nextvalue, pushwith, predicate, indexed write and latch.
        let mut code = crate::insn::decode_insns(&[
            0xd1, 0x78, 0xd6, 0x24, 0, 0xd7, 0x60, 1, 0x2c, 2, 0x42, 1, 0x63, 4, 0x10, 0, 0, 0, 0x09,
            0xd2, 0xd3, 0x23, 0x2a, 0x63, 5, 0x1c, 0x60, 1, 0x24, 7, 0x14, 0, 0, 0, 0x62, 4, 0xd3,
            0x62, 5, 0x61, 2, 0x1d, 0x32, 2, 3, 0x11, 0, 0, 0, 0x62, 4, 0x48,
        ])
        .unwrap();
        for (from, to) in [
            ("jump", "hasnext2"),
            ("ifne", "popscope"),
            ("iftrue", "label"),
        ] {
            let offset = code.iter().find(|i| i.name == to).unwrap().offset;
            code.iter_mut().find(|i| i.name == from).unwrap().targets = vec![offset];
        }
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        xml_filter::normalize(&abc, &mut view, &[]);
        assert!(view.iter().any(|i| i.name == "xml_filter_eq"));
        assert_eq!(view[0].name, "getlocal1");
        let target = code.iter().find(|i| i.name == "nextvalue").unwrap().offset;
        code[0].targets.push(target);
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        xml_filter::normalize(&abc, &mut view, &[]);
        assert!(view.iter().any(|i| i.name == "checkfilter"));
        code[0].targets.clear();
        code.iter_mut()
            .find(|i| i.name == "hasnext2")
            .unwrap()
            .values
            .swap(0, 1);
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        xml_filter::normalize(&abc, &mut view, &[]);
        assert!(view.iter().any(|i| i.name == "checkfilter"));
    }

    #[test]
    fn discarded_xml_filter_is_evaluated_as_a_statement() {
        let (mut abc, _) = terminal_try_return_test();
        abc.pool.strings[0] = "XMLList".into();
        abc.pool.strings.push(String::new());
        abc.pool.multinames.push(swfdec_abc::model::Multiname {
            kind: 0x1b,
            name: 0,
            ns: 0,
            ns_set: 0,
            qname: 0,
            params: vec![],
        });
        // ASC discards the result with kill instead of getlocal followed by kill.
        let mut code = crate::insn::decode_insns(&[
            0x24, 0, 0xd7, 0xd1, 0x78, 0x82, 0xd6, 0x60, 1, 0x2c, 2, 0x42, 1, 0x63, 4, 0x10, 0, 0, 0,
            0x09, 0xd2, 0xd3, 0x23, 0x2a, 0x63, 5, 0x2a, 0x63, 6, 0x1c, 0x60, 1, 0x24, 7, 0x14, 0, 0,
            0, 0x62, 4, 0xd3, 0x62, 5, 0x61, 2, 0x1d, 0x08, 6, 0x08, 5, 0x32, 2, 3, 0x11, 0, 0, 0,
            0x08, 2, 0x08, 3, 0x08, 4, 0x47,
        ])
        .unwrap();
        for (from, to) in [
            ("jump", "hasnext2"),
            ("ifne", "popscope"),
            ("iftrue", "label"),
        ] {
            let offset = code.iter().find(|i| i.name == to).unwrap().offset;
            code.iter_mut().find(|i| i.name == from).unwrap().targets = vec![offset];
        }
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        xml_filter::normalize(&abc, &mut view, &[]);
        let ops: Vec<_> = view
            .iter()
            .map(|i| i.name)
            .filter(|n| *n != "nop")
            .collect();
        assert_eq!(
            ops,
            [
                "getlocal1",
                "getlex",
                "pushbyte",
                "xml_filter_eq",
                "pop",
                "returnvoid"
            ]
        );
    }

    #[test]
    fn shared_return_suffix_does_not_drop_the_other_incoming_path() {
        let (mut abc, mut body) = terminal_try_return_test();
        body.exceptions.clear();
        body.local_count = 3;
        body.max_stack = 1;
        // If r1 then return r2 or 1 depending on r2, else return r2.
        body.code = vec![
            0xd1, 0x12, 8, 0, 0,
            0xd2, 0x11, 3, 0, 0,
            0x24, 1, 0x48, 0xd2, 0x48,
        ];
        abc.methods[0].params = vec![0, 0];
        abc.bodies.push(body.clone());
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let tree = decompile_body(&abc, &body, 0, &insns, "shared").unwrap();
        let text = crate::fd::render::body_to_source(&tree, &Default::default()).unwrap();
        assert!(!text.contains("§§"), "{text}");
        assert!(text.contains("return 1;") && text.contains("return _loc2_;"), "{text}");
    }

    #[test]
    fn literal_latch_respects_independent_branch_entries() {
        let original = crate::insn::decode_insns(&[0x09, 0x26, 0x11, 0xfa, 0xff, 0xff, 0x47]).unwrap();
        let mut code = std::borrow::Cow::Borrowed(original.as_slice());
        normalize_literal_latches(&mut code, &[]);
        assert_eq!(code[1].name, "nop");
        assert_eq!(code[2].name, "jump");
        assert_eq!(code[2].target(), Some(0));
        let original = crate::insn::decode_insns(&[
            0x10, 2, 0, 0, 0x09, 0x26, 0x11, 0xfa, 0xff, 0xff, 0x47
        ]).unwrap();
        let mut code = std::borrow::Cow::Borrowed(original.as_slice());
        normalize_literal_latches(&mut code, &[]);
        assert_eq!(code[3].name, "iftrue");
    }

    #[test]
    fn backward_strict_comparisons_dispatch_to_distinct_switch_bodies() {
        let (mut abc, mut body) = terminal_try_return_test();
        body.exceptions.clear();
        body.max_stack = 2;
        body.local_count = 3;
        // Save r1, jump over the cases, dispatch backwards to offsets 6 and 9.
        body.code = vec![
            0xd1, 0xd6, 0x10, 6, 0, 0,
            0x24, 10, 0x48, 0x24, 20, 0x48,
            0x24, 1, 0xd2, 0x19, 0xf3, 0xff, 0xff,
            0x24, 2, 0xd2, 0x19, 0xef, 0xff, 0xff,
            0x20, 0x48,
        ];
        abc.methods[0].params = vec![0];
        abc.bodies.push(body.clone());
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let tree = decompile_body(&abc, &body, 0, &insns, "dispatch").unwrap();
        let text = crate::fd::render::body_to_source(&tree, &Default::default()).unwrap();
        for token in ["switch(", "case 1:", "case 2:", "return 10;", "return 20;", "return null;"] {
            assert_eq!(text.matches(token).count(), 1, "{text}");
        }
    }

    #[test]
    fn lexical_class_call_keeps_package_before_import_folding() {
        use swfdec_abc::model::{mn_kind, ns_kind, ClassInfo, ConstantPool, InstanceInfo, Multiname, Namespace};
        let (mut abc, mut body) = terminal_try_return_test();
        abc.pool = ConstantPool {
            strings: vec!["sample.events".into(), "Event".into()],
            namespaces: vec![Namespace { kind: ns_kind::PACKAGE, name: 1 }],
            multinames: vec![Multiname {
                kind: mn_kind::QNAME, name: 2, ns: 1, ns_set: 0, qname: 0, params: vec![],
            }],
            ..ConstantPool::default()
        };
        abc.instances.push(InstanceInfo {
            name: 1, super_index: 0, flags: 0, protected_ns: 0,
            interfaces: vec![], iinit: 1, traits: vec![],
        });
        abc.classes.push(ClassInfo { cinit: 1, traits: vec![] });
        abc.methods[0].params = vec![0];
        abc.methods[0].return_type = 0;
        body.exceptions.clear();
        body.local_count = 2;
        body.max_stack = 2;
        // findpropstrict Event; getlocal1; callproperty Event, 1; returnvalue.
        body.code = vec![0x5d, 1, 0xd1, 0x46, 1, 1, 0x48];
        abc.bodies.push(body.clone());
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let tree = decompile_body(&abc, &body, 0, &insns, "cast QName").unwrap();
        let text = crate::fd::render::body_to_source(&tree, &Default::default()).unwrap();
        assert!(text.contains("return sample.events.Event(_loc1_);"), "{text}");
        // Selecting the same QName on an explicit instance is not a cast.
        body.code = vec![0xd1, 0xd1, 0x46, 1, 1, 0x48];
        abc.bodies[0] = body.clone();
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let tree = decompile_body(&abc, &body, 0, &insns, "receiver call").unwrap();
        let text = crate::fd::render::body_to_source(&tree, &Default::default()).unwrap();
        assert!(text.contains("return _loc1_.Event(_loc1_);"), "{text}");
    }

    #[test]
    fn short_circuit_dynamic_call_keeps_receiver_in_right_branch() {
        use swfdec_abc::model::{mn_kind, ns_kind, ConstantPool, Multiname, Namespace, NsSet};
        let (mut abc, mut body) = terminal_try_return_test();
        abc.pool = ConstantPool {
            strings: vec!["holder".into(), "operate".into()],
            namespaces: vec![Namespace { kind: ns_kind::PACKAGE, name: 0 }],
            ns_sets: vec![NsSet { ns: vec![1] }],
            multinames: vec![
                Multiname { kind: mn_kind::QNAME, name: 1, ns: 1, ns_set: 0, qname: 0, params: vec![] },
                Multiname { kind: mn_kind::MULTINAMEL, name: 0, ns: 0, ns_set: 1, qname: 0, params: vec![] },
            ],
            ..ConstantPool::default()
        };
        abc.methods[0].params = vec![0, 0];
        abc.methods[0].return_type = 0;
        body.exceptions.clear();
        body.local_count = 4;
        body.max_stack = 4;
        // r1 && Boolean(r2.holder["operate"]()) with a one-use AVM2 alias.
        body.code = vec![
            0xd1, 0x2a, 0x12, 16, 0, 0, 0x29, 0xd2, 0x66, 1, 0x2a,
            0xd7, 0x2c, 2, 0x66, 2, 0xd3, 0x41, 0, 0x08, 3, 0x76, 0x48,
        ];
        abc.bodies.push(body.clone());
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let tree = decompile_body(&abc, &body, 0, &insns, "call predicate").unwrap();
        let text = crate::fd::render::body_to_source(&tree, &Default::default()).unwrap();
        assert!(text.contains(r#"&& Boolean(_loc2_.holder["operate"]())"#), "{text}");
        assert_eq!(text.matches("holder").count(), 1, "{text}");
        assert!(!text.contains("_loc3_"), "{text}");
    }

    #[test]
    fn property_update_uses_dup_position_and_checks_both_registers() {
        let (abc, _) = terminal_try_return_test();
        for (ops, expected) in [([0x2a, 0xc0], "postfix_increment"), ([0xc1, 0x2a], "prefix_decrement")] {
            let mut insns = crate::insn::decode_insns(&[
                0xd0, 0x2a, 0x63, 6, 0x66, 1, ops[0], ops[1], 0x63, 7, 0x62, 6, 0x62, 7,
                0x61, 1, 0x08, 7, 0x08, 6,
            ]).unwrap();
            let normalize = |input: &[crate::insn::Insn]| {
                let mut code = std::borrow::Cow::Borrowed(input);
                normalize_property_updates(&abc, &mut code);
                code[4].name
            };
            assert_eq!(normalize(&insns), expected);
            insns[7].values[0] = 5;
            assert_eq!(normalize(&insns), insns[4].name);
            insns[7].values[0] = 6;
            let target = insns[3].offset;
            insns[0].targets.push(target);
            assert_eq!(normalize(&insns), insns[4].name);
        }
    }

    #[test]
    fn assignment_test_requires_a_killed_copy_and_a_reference_coercion() {
        let (mut abc, _) = terminal_try_return_test();
        let mut insns = crate::insn::decode_insns(&[
            0x2a, 0x63, 9, 0x80, 1, 0x63, 6, 0x62, 9, 0x08, 9, 0x20, 0xab,
        ]).unwrap();
        let normalize = |abc: &Abc, input: &[crate::insn::Insn]| {
            let mut code = std::borrow::Cow::Borrowed(input);
            normalize_assignment_tests(abc, &mut code);
            code[3].name
        };
        assert_eq!(normalize(&abc, &insns), "setlocal");
        abc.pool.namespaces.push(swfdec_abc::model::Namespace {
            kind: swfdec_abc::model::ns_kind::PACKAGE, name: 1,
        });
        abc.pool.multinames[0].ns = 1;
        assert_eq!(normalize(&abc, &insns), "assignment_test");
        insns[5].values[0] = 6;
        assert_eq!(normalize(&abc, &insns), "setlocal");
    }

    #[test]
    fn object_return_moves_only_past_a_throwing_handler() {
        let (mut abc, body) = terminal_try_return_test();
        abc.pool.strings[0] = "Object".into();
        let code = crate::insn::decode_insns(&[0xd1, 0x48, 0x03, 0x47]).unwrap();
        for (value, tail, expected) in [
            (local(1), K::Throw, true),
            (local(1), K::ReturnVoid, false),
            (plain(K::Null), K::Throw, false),
        ] {
            let ret = item::mk(K::ReturnValue, Some(1), None, item::prec::NOPRECEDENCE, Some(value));
            let mut items = vec![plain(K::Try {
                try_commands: vec![ret.clone()],
                catch_exceptions: vec![0], catch_names: vec!["e".into()], catch_types: vec!["*".into()],
                catch_commands: vec![vec![plain(tail)]], finally_commands: vec![], fin_catch_name: None,
            })];
            move_terminal_local_return(&abc, &body, &code, &mut items);
            assert_eq!(Rc::ptr_eq(items.last().unwrap(), &ret), expected);
        }
    }

    #[test]
    fn guarded_try_moves_only_the_original_tail_return() {
        let code = crate::insn::decode_insns(&[
            0x12, 2, 0, 0, 0x20, 0x48, 0x20, 0xf0, 1, 0x48,
        ]).unwrap();
        for src in [2, 5] {
            let ret = item::mk(K::ReturnValue, Some(src), None, item::prec::NOPRECEDENCE,
                Some(plain(K::Null)));
            let guard = plain(K::If {
                expression: plain(K::False), on_true: vec![ret.clone()], on_false: vec![],
                decision_part: 0, on_true_part: 0, on_false_part: 0,
            });
            let handler = plain(K::Try {
                try_commands: vec![plain(K::ReturnValue)],
                catch_exceptions: vec![0], catch_names: vec!["e".into()], catch_types: vec!["*".into()],
                catch_commands: vec![vec![plain(K::Throw)]], finally_commands: vec![], fin_catch_name: None,
            });
            let mut items = [guard, handler];
            restore_guarded_try_return(&code, &mut items);
            assert_eq!(Rc::ptr_eq(&items[1], &ret), src == 5);
        }
    }

    #[test]
    fn short_circuit_branch_retains_the_shared_increment() {
        let (mut abc, mut body) = terminal_try_return_test();
        body.exceptions.clear();
        body.max_stack = 2;
        body.local_count = 3;
        // if (r1 == 1 || r1 == 2) ++r2; return r2;
        body.code = vec![
            0xd1, 0x24, 1, 0x13, 7, 0, 0,
            0xd1, 0x24, 2, 0x14, 6, 0, 0,
            // The taken path skips debugline 56, the other path lands on it.
            0xc2, 2, 0x10, 2, 0, 0, 0xf0, 56, 0xd2, 0x48,
        ];
        abc.methods[0].params = vec![0, 0];
        abc.bodies.push(body.clone());
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let tree = decompile_body(&abc, &body, 0, &insns, "predicate").unwrap();
        let text = crate::fd::render::body_to_source(&tree, &Default::default()).unwrap();
        assert!(text.contains("||") && !text.contains("§§"), "{text}");
        assert_eq!(text.matches("++").count(), 1, "{text}");
        assert_eq!(text.matches("return ").count(), 1, "{text}");
    }

    #[test]
    fn typed_try_restores_only_the_original_dead_null_epilogue() {
        let (abc, body) = terminal_try_return_test();
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let returned = |src| {
            item::mk(
                K::ReturnValue,
                Some(src),
                None,
                item::prec::NOPRECEDENCE,
                Some(item::mk(K::Null, Some(src - 1), None, item::prec::PRIMARY, None)),
            )
        };
        let try_item = plain(K::Try {
            try_commands: vec![returned(1)],
            catch_exceptions: vec![0],
            catch_names: vec!["e".into()],
            catch_types: vec!["*".into()],
            catch_commands: vec![vec![returned(4)]],
            finally_commands: vec![],
            fin_catch_name: None,
        });
        let mut branch = vec![try_item.clone()];
        restore_typed_try_null_epilogue(&abc, &body, &insns, &mut branch);
        assert_eq!(branch.len(), 2);
        let tail = branch[1].borrow();
        assert!(matches!(tail.k, K::ReturnValue));
        assert_eq!(tail.src, Some(8));
        assert!(matches!(tail.value.as_ref().unwrap().borrow().k, K::Null));

        let mut ordinary = vec![returned(1)];
        restore_typed_try_null_epilogue(&abc, &body, &insns, &mut ordinary);
        assert_eq!(ordinary.len(), 1, "a plain exit must not gain a dead tail");

        let mut with_live_edge = insns.clone();
        with_live_edge[0].targets.push(insns[7].offset);
        let mut branch = vec![try_item.clone()];
        restore_typed_try_null_epilogue(&abc, &body, &with_live_edge, &mut branch);
        assert_eq!(branch.len(), 1, "a live edge must be recovered by the CFG, not hidden");

        let mut handler_entry = body.clone();
        handler_entry.exceptions[0].target = insns[7].offset as u32;
        let mut branch = vec![try_item.clone()];
        restore_typed_try_null_epilogue(&abc, &handler_entry, &insns, &mut branch);
        assert_eq!(branch.len(), 1, "an exception edge is not a dead tail");

        let mut no_value = abc;
        no_value.methods[0].return_type = 0;
        let mut branch = vec![try_item.clone()];
        restore_typed_try_null_epilogue(&no_value, &body, &insns, &mut branch);
        assert_eq!(branch.len(), 1, "an untyped method needs no source compatibility tail");

        no_value.methods[0].return_type = 1;
        no_value.pool.strings[0] = "void".into();
        restore_typed_try_null_epilogue(&no_value, &body, &insns, &mut branch);
        assert_eq!(branch.len(), 1, "a void method needs no source compatibility tail");
    }

    #[test]
    fn typed_try_null_epilogue_accepts_only_an_unreachable_protected_end_jump() {
        // try return, unreachable jump over the catch to the final pushnull,
        // handler return, then dead post-catch cleanup and null return.
        let code = [0x20, 0x48, 0x10, 0x06, 0, 0, 0x29, 0x20, 0x48, 0x1d, 0x08, 0x01, 0x20, 0x48];
        let mut insns = crate::insn::decode_insns(&code).unwrap();
        let exceptions = [swfdec_abc::model::ExceptionInfo {
            start: 0, end: 2, target: 6, type_index: 0, name_index: 0,
        }];
        assert_eq!(typed_try_null_epilogue(&insns, &exceptions), Some((5, 8, 9)));
        insns[0].targets.push(2);
        assert_eq!(typed_try_null_epilogue(&insns, &exceptions), None);
    }

    #[test]
    fn switch_order_advances_after_placing_a_successor() {
        let mut cases = [(0, 0), (3, 3), (2, 2), (1, 1)];
        let mut queries = 0;
        order_switch_bodies(&mut cases, |a, b| {
            queries += 1;
            assert!(queries < 40, "switch ordering stopped making progress");
            a < b
        });
        assert_eq!(cases, [(0, 0), (1, 1), (2, 2), (3, 3)]);
    }

    #[test]
    fn switch_order_keeps_mutually_reachable_cases_stable() {
        let mut cases = [(0, 0), (1, 1), (2, 2)];
        order_switch_bodies(&mut cases, |_, _| true);
        assert_eq!(cases, [(0, 0), (1, 1), (2, 2)]);
    }

    #[test]
    #[ignore = "requires the fixed local chat.swf fixture"]
    fn chat_resource_manager_dynamic_call_keeps_one_receiver_evaluation() {
        use swfdec_core::{tags::code, Swf};

        let path = std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF");
        let swf = Swf::parse(&std::fs::read(path).unwrap()).unwrap();
        let tag = &swf.timeline.tags[132];
        assert_eq!(tag.code, code::DO_ABC2);
        let name_end = 4 + tag.body[4..].iter().position(|byte| *byte == 0).unwrap();
        let abc = Abc::parse(&tag.body[name_end + 1..]).unwrap();
        let body = &abc.bodies[642];
        assert_eq!(body.method, 973);
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let graph = decompile_body(&abc, body, 642, &insns, "resource module ready").unwrap();
        let rendered =
            crate::fd::render::body_to_source(&graph, &crate::fd::render::RenderCtx::default())
                .unwrap();
        assert!(rendered.contains(r#"_loc1_.relatedObject["info"]()"#), "{rendered}");
        assert_eq!(rendered.matches("relatedObject").count(), 1, "{rendered}");
        assert!(!rendered.contains("_loc3_"), "{rendered}");
    }

    #[test]
    #[ignore = "requires the fixed local chat.swf fixture"]
    fn chat_typed_matrix_construction_chains() {
        use swfdec_core::{tags::code, Swf};

        let path = std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF");
        let swf = Swf::parse(&std::fs::read(path).unwrap()).unwrap();
        let tag = &swf.timeline.tags[132];
        assert_eq!(tag.code, code::DO_ABC2);
        let name_end = 4 + tag.body[4..].iter().position(|byte| *byte == 0).unwrap();
        let abc = Abc::parse(&tag.body[name_end + 1..]).unwrap();
        for (index, method, property, ty) in [
            (71, 184, "_computedMatrix", "Matrix"),
            (72, 185, "_computedMatrix3D", "Matrix3D"),
            (214, 346, "_matrix", "Matrix"),
            (217, 349, "_matrix3D", "Matrix3D"),
        ] {
            let body = &abc.bodies[index];
            assert_eq!(body.method, method);
            let insns = crate::insn::decode_insns(&body.code).unwrap();
            let graph = decompile_body(&abc, body, index, &insns, "matrix initialization").unwrap();
            let rendered =
                crate::fd::render::body_to_source(&graph, &crate::fd::render::RenderCtx::default())
                    .unwrap();
            let chained = format!("_loc1_ = this.{property} = new flash.geom.{ty}();");
            assert!(rendered.contains(&chained), "{rendered}");
            assert_eq!(rendered.matches(&format!("new flash.geom.{ty}()")).count(), 1);
        }
    }

    #[test]
    #[ignore = "requires the fixed local chat.swf fixture"]
    fn chat_label_button_recovers_conversion_and_property_chain() {
        use swfdec_core::{tags::code, Swf};

        let path = std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF");
        let swf = Swf::parse(&std::fs::read(path).unwrap()).unwrap();
        let tag = &swf.timeline.tags[132];
        assert_eq!(tag.code, code::DO_ABC2);
        let name_end = 4 + tag.body[4..].iter().position(|byte| *byte == 0).unwrap();
        let abc = Abc::parse(&tag.body[name_end + 1..]).unwrap();
        let body = &abc.bodies[1645];
        assert_eq!(body.method, 2038);
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let graph = decompile_body(&abc, body, 1645, &insns, "LabelButton.align").unwrap();
        let rendered =
            crate::fd::render::body_to_source(&graph, &crate::fd::render::RenderCtx::default())
                .unwrap();
        assert_eq!(
            rendered
                .matches("this.textField.width = _loc3_ = _loc7_;")
                .count(),
            2,
            "{rendered}"
        );
        assert!(rendered.contains("this.textField.height = _loc4_ = _loc8_;"), "{rendered}");
        assert!(!rendered.contains("_loc9_"), "{rendered}");
    }

    #[test]
    #[ignore = "requires the fixed local chat.swf fixture"]
    fn chat_size_setters_fold_property_and_super_chain() {
        use swfdec_core::{tags::code, Swf};

        let path = std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF");
        let swf = Swf::parse(&std::fs::read(path).unwrap()).unwrap();
        let tag = &swf.timeline.tags[132];
        assert_eq!(tag.code, code::DO_ABC2);
        let name_end = 4 + tag.body[4..].iter().position(|byte| *byte == 0).unwrap();
        let abc = Abc::parse(&tag.body[name_end + 1..]).unwrap();
        for index in [933, 1039] {
            let body = &abc.bodies[index];
            let insns = crate::insn::decode_insns(&body.code).unwrap();
            let graph = decompile_body(&abc, body, index, &insns, "size setters").unwrap();
            let rendered =
                crate::fd::render::body_to_source(&graph, &crate::fd::render::RenderCtx::default())
                    .unwrap();
            assert!(rendered.contains("super.width = this._width = _loc1_;"), "{rendered}");
            assert!(rendered.contains("super.height = this._height = _loc2_;"), "{rendered}");
            assert!(!rendered.contains("_temp_"), "{rendered}");
        }
    }

    #[test]
    #[ignore = "requires the fixed local chat.swf fixture"]
    fn chat_scrollbar_enabled_captures_receivers_before_rhs() {
        use swfdec_core::{tags::code, Swf};

        let path = std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF");
        let swf = Swf::parse(&std::fs::read(path).unwrap()).unwrap();
        let tag = &swf.timeline.tags[132];
        assert_eq!(tag.code, code::DO_ABC2);
        let name_end = 4 + tag.body[4..].iter().position(|byte| *byte == 0).unwrap();
        let abc = Abc::parse(&tag.body[name_end + 1..]).unwrap();
        let body = &abc.bodies[1355];
        assert_eq!(body.method, 1748);
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let graph = decompile_body(&abc, body, 1355, &insns, "ScrollBar.enabled").unwrap();
        let rendered = crate::fd::render::body_to_source(
            &graph,
            &crate::fd::render::RenderCtx::default(),
        )
        .unwrap();
        assert!(
            rendered.contains(
                "this.downArrow.enabled = this.track.enabled = this.thumb.enabled = this.upArrow.enabled = "
            ),
            "{rendered}"
        );
        assert!(!rendered.contains("var _loc2_"), "{rendered}");
    }

    #[test]
    #[ignore = "requires the fixed local chat.swf fixture"]
    fn chat_compound_transform_retains_typed_prologue_locals() {
        use swfdec_core::{tags::code, Swf};

        let path = std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF");
        let swf = Swf::parse(&std::fs::read(path).unwrap()).unwrap();
        let tag = &swf.timeline.tags[132];
        assert_eq!(tag.code, code::DO_ABC2);
        let name_end = 4 + tag.body[4..].iter().position(|byte| *byte == 0).unwrap();
        let abc = Abc::parse(&tag.body[name_end + 1..]).unwrap();
        let body = &abc.bodies[216];
        assert_eq!(body.method, 348);
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let graph = decompile_body(&abc, body, 216, &insns, "CompoundTransform").unwrap();
        let regs: Vec<i32> = graph.iter().filter_map(|node| {
            let node = node.borrow();
            let K::Declaration { assignment, .. } = &node.k else { return None; };
            let assignment = assignment.borrow();
            match assignment.k {
                K::SetLocal { reg, .. } => Some(reg),
                _ => None,
            }
        }).collect();
        assert!(regs.contains(&1) && regs.contains(&2), "root declarations: {regs:?}");
        let rendered = crate::fd::render::body_to_source(
            &graph,
            &crate::fd::render::RenderCtx::default(),
        ).unwrap();
        assert!(rendered.contains("var _loc1_:Vector.<flash.geom.Vector3D> = null;"), "{rendered}");
        assert!(rendered.contains("_loc1_ = this._matrix3D.decompose();"), "{rendered}");
        assert!(rendered.contains("var _loc2_:flash.geom.Vector3D = null;"), "{rendered}");
    }

    #[test]
    #[ignore = "requires the fixed local chat.swf fixture"]
    fn chat_flex_content_holder_recovers_constructor_chain() {
        use swfdec_core::{tags::code, Swf};

        let path = std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF");
        let swf = Swf::parse(&std::fs::read(path).unwrap()).unwrap();
        let tag = &swf.timeline.tags[132];
        assert_eq!(tag.code, code::DO_ABC2);
        let name_end = 4 + tag.body[4..].iter().position(|byte| *byte == 0).unwrap();
        let abc = Abc::parse(&tag.body[name_end + 1..]).unwrap();
        let names = Names::new(&abc);
        let class = abc.instances.iter().position(|inst| {
            names.get_name_with_ns(inst.name, false).to_raw() == "mx.flash.FlexContentHolder"
        }).unwrap();
        let init = abc.instances[class].iinit;
        let (body_index, body) = abc.bodies.iter().enumerate()
            .find(|(_, body)| body.method == init).unwrap();
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let mut context = MethodContext::default();
        context.class_index = class as i32;
        let graph = decompile_body_with_context(
            &abc, body, body_index, &insns, "FlexContentHolder", &context,
        ).unwrap();
        let rendered = crate::fd::render::body_to_source(
            &graph,
            &crate::fd::render::RenderCtx::default(),
        ).unwrap();
        assert!(rendered.contains("$scaleX = $scaleY = 1;"), "{rendered}");
        assert!(!rendered.contains("_loc1_"), "{rendered}");
    }

    #[test]
    fn recovers_null_prologue_locals_with_abc_reference_types() {
        use swfdec_abc::model::{mn_kind, ns_kind, ConstantPool, Multiname, Namespace};
        let qname = |name, ns| Multiname {
            kind: mn_kind::QNAME,
            name,
            ns,
            ns_set: 0,
            qname: 0,
            params: Vec::new(),
        };
        let abc = Abc {
            pool: ConstantPool {
                strings: ["__AS3__.vec", "Vector", "flash.geom", "Vector3D"]
                    .map(str::to_owned)
                    .into(),
                namespaces: vec![
                    Namespace { kind: ns_kind::PACKAGE, name: 1 },
                    Namespace { kind: ns_kind::PACKAGE, name: 3 },
                ],
                multinames: vec![
                    qname(2, 1),
                    qname(4, 2),
                    Multiname {
                        kind: mn_kind::TYPENAME,
                        name: 0,
                        ns: 0,
                        ns_set: 0,
                        qname: 1,
                        params: vec![2],
                    },
                ],
                ..ConstantPool::default()
            },
            ..Abc::default()
        };
        let insns = crate::insn::decode_insns(&[
            0xD0, 0x30, 0x20, 0x80, 3, 0xD5, 0x20, 0x80, 2, 0xD6, 0x47,
        ])
        .unwrap();
        let declarations = unused_prologue_local_declarations(&abc, &insns, 1, 3, &HashSet::new());
        assert_eq!(declarations.len(), 2);
        for (decl, (expected_reg, expected_type)) in
            declarations.iter().zip([(1, "Vector.<Vector3D>"), (2, "flash.geom.Vector3D")])
        {
            let decl = decl.borrow();
            let K::Declaration { assignment, ty: Some(ty), type_is_null: true, .. } = &decl.k else {
                panic!("expected a typed null declaration");
            };
            let assignment = assignment.borrow();
            assert!(matches!(assignment.k, K::SetLocal { reg, .. } if reg == expected_reg));
            let ty = ty.borrow();
            let K::Type { full_type_name, .. } = &ty.k else {
                panic!("expected an ABC reference type");
            };
            assert_eq!(full_type_name.to_raw(), expected_type);
        }
    }


    fn plain(k: K) -> It {
        item::mk(k, None, None, item::prec::PRIMARY, None)
    }

    fn local(register: i32) -> It {
        plain(K::LocalReg {
            reg: register,
            computed_value: None,
            ty: None,
            computed_result: None,
            is_ct: false,
        })
    }

    fn local_with_value(register: i32, value: It) -> It {
        plain(K::LocalReg {
            reg: register,
            computed_value: Some(value),
            ty: None,
            computed_result: None,
            is_ct: false,
        })
    }

    fn string(value: &str) -> It {
        plain(K::Str {
            value: value.to_string(),
            number_value: None,
        })
    }

    fn local_assignment(register: i32, value: It) -> It {
        item::mk(
            K::SetLocal {
                reg: register,
                declaration: None,
                compound_value: None,
                compound_operator: None,
                ty: None,
                hide_value: false,
                caused_by_dup: false,
                directly_caused_by_dup: false,
            },
            None,
            None,
            item::prec::ASSIGNMENT,
            Some(value),
        )
    }

    #[test]
    fn conditional_assignment_gets_a_declaration_without_replaying_the_expression() {
        let write = local_assignment(4, plain(K::Int(7)));
        let branch = plain(K::Ternary {
            expression: local(1), on_true: write.clone(), on_false: plain(K::Int(2)),
        });
        let mut items = vec![item::mk(
            K::ReturnValue, None, None, item::prec::PRIMARY, Some(branch),
        )];
        inject_local_declarations_in_list(&mut items, 2, &mut HashSet::new());
        unite_local_declaration_types(&items);
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0].borrow().k,
            K::Declaration { assignment, show_value: false, .. } if Rc::ptr_eq(assignment, &write)));
        let source = crate::fd::render::body_to_source(&items, &Default::default()).unwrap();
        assert!(source.contains("var _loc4_:int;"), "{source}");
        assert_eq!(source.matches(" = 7").count(), 1, "{source}");
    }

    #[test]
    fn coerced_nextvalue_keeps_the_receiver_and_rejects_a_branch_into_the_copy() {
        let mut code = crate::insn::decode_insns(&[
            0x23, 0x80, 1, 0x2a, 0x63, 6, 0x47,
        ]).unwrap();
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        normalize_coerced_iterators(&mut view);
        assert_eq!(view[0].name, "nextvalue");
        assert_eq!(view[1].name, "coerce");
        assert_eq!(local_write(&view[2]), Some(6));
        assert_eq!(local_read(&view[3]), Some(6));
        assert_eq!(code[2].name, "dup");
        code.extend(crate::insn::decode_insns(&[0x10, 0xff, 0xff, 0xff]).unwrap());
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        normalize_coerced_iterators(&mut view);
        assert!(matches!(view, std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn enumeration_shared_return_keeps_all_cases_and_rejects_external_entries() {
        let mut code = crate::insn::decode_insns(&[
            0x63, 4, 0x10, 4, 0, 0, // store selector, jump to first test
            0x09, 0x09, 0xd1, 0x48, // two labels, return local 1
            0x24, 3, 0x62, 4, 0x19, 0xf4, 0xff, 0xff, // target 6
            0x24, 8, 0x62, 4, 0x19, 0xed, 0xff, 0xff, // target 7
            0x32, 5, 6,
        ]).unwrap();
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        normalize_enumeration_returns(&mut view);
        let ops: Vec<_> = view.iter().map(|i| i.name).filter(|&name| name != "nop").collect();
        assert_eq!(ops, ["setlocal", "pushbyte", "getlocal", "strictequals",
            "pushbyte", "getlocal", "strictequals", "case_or", "iffalse",
            "getlocal1", "returnvalue", "hasnext2"]);
        assert_eq!(view.iter().find(|i| i.name == "iffalse").unwrap().target(), Some(26));
        assert!(code.iter().zip(view.iter()).all(|(a,b)| (a.offset,a.next) == (b.offset,b.next)));
        code.extend(crate::insn::decode_insns(&[0x10, 2, 0, 0]).unwrap());
        let mut view = std::borrow::Cow::Borrowed(code.as_slice());
        normalize_enumeration_returns(&mut view);
        assert!(matches!(view, std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn comma_expression_keeps_the_local_declaration_for_a_literal_store() {
        let mut items = vec![local_assignment(2, plain(K::Null)),
            plain(K::CommaExpression { commands: vec![
                local_assignment(2, plain(K::Int(7))), local(1),
            ] })];
        inject_local_declarations_in_list(&mut items, 2, &mut HashSet::new());
        let source = crate::fd::render::body_to_source(&items, &Default::default()).unwrap();
        assert!(source.contains("var _loc2_"), "{source}");
        assert_eq!(source.matches(" = 7").count(), 1, "{source}");
    }

    #[test]
    fn regular_enumerations_declare_a_shared_iterator_once() {
        let (abc, mut body) = terminal_try_return_test();
        body.local_count = 6;
        let mut items = vec![
            plain(K::ForEachIn {
                loop_id: 0, iterator: local(5), collection: local(1), commands: vec![],
            }),
            plain(K::ForIn {
                loop_id: 1, iterator: local(5), collection: local(1), commands: vec![],
            }),
        ];
        let mut iterators = Vec::new();
        restore_single_iteration_enumerations(&mut items, &mut iterators, &[]);
        inject_root_local_declarations(&abc, &body, &[], &mut items, &iterators);
        let source = crate::fd::render::body_to_source(&items, &Default::default()).unwrap();
        assert_eq!(source.matches("var _loc5_").count(), 1, "{source}");
        assert_eq!(source.matches("_loc5_ in ").count(), 2, "{source}");
    }

    #[test]
    fn enumeration_coercion_refines_the_null_seed() {
        let assignment = local_assignment(2, plain(K::Null));
        if let K::SetLocal { ty, .. } = &mut assignment.borrow_mut().k {
            *ty = Some(crate::fd::behav::type_null());
        }
        let iterator = local(2);
        if let K::LocalReg { ty, .. } = &mut iterator.borrow_mut().k {
            *ty = Some(crate::fd::behav::type_string());
        }
        let mut items = vec![assignment, plain(K::ForIn {
            loop_id: 0, iterator, collection: local(1), commands: vec![],
        })];
        inject_local_declarations_in_list(&mut items, 2, &mut HashSet::new());
        unite_local_declaration_types(&items);
        let source = crate::fd::render::body_to_source(&items, &Default::default()).unwrap();
        assert!(source.contains("var _loc2_:String = null;"), "{source}");
    }

    #[test]
    fn set_temporary_is_promoted_to_its_first_local_store() {
        let initializer = plain(K::Int(7));
        let temp = item::mk(
            K::Temporary { temp: 3 },
            None,
            None,
            item::prec::PRIMARY,
            Some(initializer.clone()),
        );
        let set_temp = item::mk(
            K::SetTemporary {
                temp: 3,
                declaration: false,
                ref_count: 2,
                suffix: String::new(),
            },
            None,
            None,
            item::prec::ASSIGNMENT,
            Some(initializer.clone()),
        );
        let assignment = local_assignment(1, temp.clone());
        let returned = item::mk(
            K::ReturnValue,
            None,
            None,
            item::prec::NOPRECEDENCE,
            Some(temp),
        );
        let mut commands = vec![set_temp, assignment.clone(), returned.clone()];

        promote_set_temporaries_to_locals(&mut commands);

        assert_eq!(commands.len(), 2);
        assert!(Rc::ptr_eq(
            assignment.borrow().value.as_ref().unwrap(),
            &initializer
        ));
        assert!(matches!(
            returned.borrow().value.as_ref().unwrap().borrow().k,
            K::LocalReg { reg: 1, .. }
        ));
    }

    #[test]
    fn duplicated_temporary_is_promoted_through_duplicate_wrappers() {
        let initializer = plain(K::Construct {
            object: string("Date"),
            args: Vec::new(),
        });
        let set_temp = item::mk(
            K::SetTemporary {
                temp: 4,
                declaration: false,
                ref_count: 2,
                suffix: String::new(),
            },
            None,
            None,
            item::prec::ASSIGNMENT,
            Some(initializer.clone()),
        );
        let duplicate = item::mk(
            K::Duplicate { temp: 4 },
            None,
            None,
            item::prec::PRIMARY,
            Some(initializer.clone()),
        );
        let assignment = local_assignment(2, duplicate);
        let later_use = item::mk(
            K::DuplicateSource {
                temp: 4,
                declaration: false,
            },
            None,
            None,
            item::prec::PRIMARY,
            Some(initializer),
        );
        let mut commands = vec![set_temp, assignment.clone(), later_use.clone()];

        promote_set_temporaries_to_locals(&mut commands);

        assert_eq!(commands.len(), 2);
        assert!(matches!(
            assignment.borrow().value.as_ref().unwrap().borrow().k,
            K::Construct { .. }
        ));
        assert!(matches!(later_use.borrow().k, K::LocalReg { reg: 2, .. }));
    }

    fn compare(op: BinOp, register: i32, value: &str) -> It {
        plain(K::BinaryOp {
            op,
            left: local(register),
            right: string(value),
            coerce_left: None,
            coerce_right: None,
        })
    }

    fn ternary(expression: It, on_true: It, on_false: It) -> It {
        plain(K::Ternary {
            expression,
            on_true,
            on_false,
        })
    }

    #[test]
    fn unclassified_all_zero_exception_requires_finally_preanalysis() {
        let instruction = crate::insn::Insn {
            offset: 10,
            op: 0,
            name: "nop",
            values: Vec::new(),
            targets: Vec::new(),
            next: 11,
        };
        let all_zero = swfdec_abc::model::ExceptionInfo {
            start: 10,
            end: 11,
            target: 11,
            type_index: 0,
            name_index: 0,
        };
        let named_wildcard = swfdec_abc::model::ExceptionInfo {
            name_index: 1,
            ..all_zero
        };
        let typed = swfdec_abc::model::ExceptionInfo {
            type_index: 1,
            ..all_zero
        };
        let parsed = HashSet::new();

        assert_eq!(
            unclassified_exception_at_part(&[all_zero], &[instruction.clone()], &parsed, (0, 0)),
            Some(0),
        );
        assert_eq!(
            unclassified_exception_at_part(
                &[named_wildcard],
                &[instruction.clone()],
                &parsed,
                (0, 0)
            ),
            None,
        );
        assert_eq!(
            unclassified_exception_at_part(&[typed], &[instruction.clone()], &parsed, (0, 0)),
            None,
        );
        assert_eq!(
            unclassified_exception_at_part(
                &[all_zero],
                &[instruction],
                &HashSet::from([0]),
                (0, 0)
            ),
            None,
        );
    }

    #[test]
    fn hasnext2_nextvalue_is_recovered_as_for_each() {
        let collection = plain(K::This {
            class_name: None,
            basic_object: false,
            show_class_name: false,
        });
        let condition = plain(K::HasNext {
            index: local(3),
            obj: local_with_value(4, collection.clone()),
        });
        let value = plain(K::NextValue {
            index: local(3),
            obj: local(4),
            local_reg: None,
        });
        let mut commands = vec![local_assignment(5, value), plain(K::ReturnVoid)];

        let (each, iterator, recovered_collection) =
            recognize_enumeration_loop(&condition, &mut commands).expect("for each pattern");

        assert!(each);
        assert!(matches!(iterator.borrow().k, K::LocalReg { reg: 5, .. }));
        assert!(Rc::ptr_eq(&recovered_collection, &collection));
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn hasnext2_nextvalue_is_recovered_through_local_declaration() {
        let collection = plain(K::This {
            class_name: None,
            basic_object: false,
            show_class_name: false,
        });
        let condition = plain(K::HasNext {
            index: local(3),
            obj: local_with_value(4, collection.clone()),
        });
        let value = plain(K::NextValue {
            index: local(3),
            obj: local(4),
            local_reg: None,
        });
        let assignment = local_assignment(5, value);
        let declaration = plain(K::Declaration {
            assignment,
            ty: None,
            type_is_null: false,
            type_is_undefined: false,
            type_is_numeric_default: false,
            show_value: true,
        });
        let mut commands = vec![declaration, plain(K::ReturnVoid)];

        let (each, iterator, recovered_collection) =
            recognize_enumeration_loop(&condition, &mut commands)
                .expect("declared for each pattern");

        assert!(each);
        assert!(matches!(iterator.borrow().k, K::LocalReg { reg: 5, .. }));
        assert!(Rc::ptr_eq(&recovered_collection, &collection));
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn hasnext2_nextvalue_folds_dup_temporary_before_iterator_assignment() {
        let collection = plain(K::This {
            class_name: None,
            basic_object: false,
            show_class_name: false,
        });
        let condition = plain(K::HasNext {
            index: local(3),
            obj: local_with_value(4, collection.clone()),
        });
        let next_value = plain(K::NextValue {
            index: local(3),
            obj: local(4),
            local_reg: None,
        });
        let duplicate = item::mk(
            K::SetTemporary {
                temp: 9,
                declaration: false,
                ref_count: 2,
                suffix: "dup".into(),
            },
            None,
            None,
            item::prec::ASSIGNMENT,
            Some(next_value.clone()),
        );
        let assigned_duplicate = plain(K::Temporary { temp: 9 });
        let assignment = local_assignment(5, assigned_duplicate);
        let mut commands = vec![duplicate, assignment, plain(K::ReturnVoid)];

        let (each, iterator, recovered_collection) =
            recognize_enumeration_loop(&condition, &mut commands)
                .expect("duplicated for each pattern");

        assert!(each);
        assert!(matches!(iterator.borrow().k, K::LocalReg { reg: 5, .. }));
        assert!(matches!(next_value.borrow().k, K::LocalReg { reg: 5, .. }));
        assert!(Rc::ptr_eq(&recovered_collection, &collection));
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn hasnext2_nextname_is_recovered_as_for_in() {
        let collection = plain(K::This {
            class_name: None,
            basic_object: false,
            show_class_name: false,
        });
        let condition = plain(K::HasNext {
            index: local(3),
            obj: local_with_value(4, collection.clone()),
        });
        let name = plain(K::NextName {
            index: local(3),
            obj: local(4),
            local_reg: None,
        });
        let mut commands = vec![local_assignment(5, name), plain(K::ReturnVoid)];

        let (each, iterator, recovered_collection) =
            recognize_enumeration_loop(&condition, &mut commands).expect("for in pattern");

        assert!(!each);
        assert!(matches!(iterator.borrow().k, K::LocalReg { reg: 5, .. }));
        assert!(Rc::ptr_eq(&recovered_collection, &collection));
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn second_pass_if_merges_matching_branch_continues() {
        let if_item = plain(K::If {
            expression: plain(K::True),
            on_true: vec![plain(K::Continue { loop_id: 7 })],
            on_false: vec![plain(K::Continue { loop_id: 7 })],
            decision_part: 0,
            on_true_part: 0,
            on_false_part: 0,
        });
        let mut items = vec![if_item.clone()];

        process_ifs(&mut items, true);

        assert_eq!(items.len(), 2);
        assert!(
            matches!(items[0].borrow().k, K::If { ref on_true, ref on_false, .. } if on_true.is_empty() && on_false.is_empty())
        );
        assert_eq!(continue_id(&items[1]), Some(7));
    }

    #[test]
    fn first_pass_keeps_if_branches_unmodified() {
        let if_item = plain(K::If {
            expression: plain(K::True),
            on_true: vec![plain(K::Continue { loop_id: 3 })],
            on_false: vec![plain(K::Continue { loop_id: 3 })],
            decision_part: 0,
            on_true_part: 0,
            on_false_part: 0,
        });
        let mut items = vec![if_item.clone()];

        process_ifs(&mut items, false);

        assert_eq!(items.len(), 1);
        assert!(
            matches!(if_item.borrow().k, K::If { ref on_true, ref on_false, .. } if on_true.len() == 1 && on_false.len() == 1)
        );
    }

    #[test]
    fn script_end_is_removed_from_tail_but_not_from_loop_tail() {
        let mut root = vec![plain(K::ScriptEnd)];
        process_script_end(&mut root);
        assert!(root.is_empty());

        let loop_item = plain(K::UniversalLoop {
            loop_id: 1,
            expression: Vec::new(),
            commands: vec![plain(K::ScriptEnd)],
        });
        let mut root = vec![loop_item.clone()];
        process_script_end(&mut root);
        assert!(
            matches!(loop_item.borrow().k, K::UniversalLoop { ref commands, .. } if commands.len() == 1)
        );
    }

    #[test]
    fn process_if_gotos2_moves_prior_labeled_exit_block() {
        let goto = plain(K::Goto {
            label_name: Some("L".to_string()),
            target_commands: Vec::new(),
        });
        let block = plain(K::Block {
            subs: vec![vec![
                plain(K::Label {
                    label_name: "L".to_string(),
                }),
                plain(K::ReturnVoid),
            ]],
        });
        let mut root = vec![block.clone(), goto];

        process_if_gotos2(&mut root);

        assert!(
            matches!(block.borrow().k, K::Block { ref subs } if subs.len() == 1 && subs[0].len() == 1 && matches!(subs[0][0].borrow().k, K::Goto { .. }))
        );
        assert!(root
            .iter()
            .any(|item| matches!(&item.borrow().k, K::Label { label_name } if label_name == "L")));
        assert!(root
            .last()
            .is_some_and(|item| matches!(item.borrow().k, K::ReturnVoid)));
    }

    #[test]
    fn propagate_breaks_rewrites_for_without_own_continue() {
        let first = plain(K::Empty);
        let final_command = plain(K::ReturnVoid);
        let loop_item = plain(K::For {
            loop_id: 4,
            first_commands: vec![first.clone()],
            expression: Some(plain(K::True)),
            final_commands: vec![final_command.clone()],
            commands: Vec::new(),
        });
        let mut items = vec![loop_item];

        propagate_breaks(&mut items);

        assert_eq!(items.len(), 2);
        assert!(Rc::ptr_eq(&items[0], &first));
        assert!(
            matches!(items[1].borrow().k, K::While { ref commands, .. } if commands.len() == 1 && Rc::ptr_eq(&commands[0], &final_command))
        );
    }

    #[test]
    fn lookup_selector_fold_restores_literal_switch_cases() {
        let selector_chain = ternary(
            compare(BinOp::StrictEq, 2, "a"),
            plain(K::Int(0)),
            ternary(
                compare(BinOp::StrictEq, 2, "b"),
                plain(K::Int(1)),
                plain(K::Int(2)),
            ),
        );
        let mut switched_object = selector_chain;
        let mut case_values = vec![
            plain(K::Int(0)),
            plain(K::Int(1)),
            plain(K::Int(2)),
            plain(K::Default),
        ];
        let mut values_mapping = vec![0, 1, 2, 2];

        let folded = fold_lookup_selector(
            &mut switched_object,
            &mut case_values,
            &mut values_mapping,
            None,
        );

        assert_eq!(folded, Some((2, 2)));
        assert!(matches!(
            switched_object.borrow().k,
            K::LocalReg { reg: 2, .. }
        ));
        assert!(matches!(case_values[0].borrow().k, K::Str { ref value, .. } if value == "a"));
        assert!(matches!(case_values[1].borrow().k, K::Str { ref value, .. } if value == "b"));
        assert!(matches!(case_values[2].borrow().k, K::Default));
        assert_eq!(values_mapping, vec![0, 1, 2]);
    }

    #[test]
    fn lookup_selector_fold_rejects_getlex_labels_without_const_trait_data() {
        use swfdec_abc::model::{
            mn_kind, ns_kind, ConstantPool, Multiname, Namespace, ScriptInfo, Trait, TraitData,
        };

        let abc = Abc {
            pool: ConstantPool {
                strings: vec!["sample".into(), "MODE_A".into()],
                namespaces: vec![Namespace {
                    kind: ns_kind::PACKAGE,
                    name: 1,
                }],
                multinames: vec![Multiname {
                    kind: mn_kind::QNAME,
                    name: 2,
                    ns: 1,
                    ns_set: 0,
                    qname: 0,
                    params: Vec::new(),
                }],
                ..ConstantPool::default()
            },
            scripts: vec![ScriptInfo {
                init: 0,
                traits: vec![Trait {
                    kind: trait_kind::CONST,
                    name: 1,
                    data: TraitData::Slot {
                        slot_id: 1,
                        type_index: 0,
                        value_index: 1,
                        value_kind: 0x03,
                    },
                    metadata: Vec::new(),
                }],
            }],
            ..Abc::default()
        };
        let names = Names::new(&abc);
        let constant = plain(K::GetLex {
            property_name: 1,
            raw: "sample.MODE_A".into(),
            ty: None,
            call_ty: None,
            is_static: false,
        });
        let expression = plain(K::BinaryOp {
            op: BinOp::StrictEq,
            left: local(3),
            right: constant.clone(),
            coerce_left: None,
            coerce_right: None,
        });
        let chain = ternary(expression, plain(K::Int(0)), plain(K::Int(1)));
        let mut switched_object = chain.clone();
        let mut case_values = vec![plain(K::Int(0)), plain(K::Int(1)), plain(K::Default)];
        let mut values_mapping = vec![0, 1, 1];

        assert_eq!(
            fold_lookup_selector(
                &mut switched_object,
                &mut case_values,
                &mut values_mapping,
                Some((&abc, &names)),
            ),
            Some((3, 1))
        );
        assert!(matches!(
            switched_object.borrow().k,
            K::LocalReg { reg: 3, .. }
        ));
        assert!(matches!(case_values[0].borrow().k, K::GetLex { .. }));
        assert!(matches!(case_values[1].borrow().k, K::Default));

        let mut non_const_abc = abc.clone();
        non_const_abc.scripts[0].traits[0].kind = trait_kind::SLOT;
        let non_const_names = Names::new(&non_const_abc);
        assert!(lookup_selector_chain(&chain, Some((&non_const_abc, &non_const_names))).is_none());
    }

    #[test]
    fn lookup_selector_fold_handles_strict_inequality_branch_polarity() {
        let selector_chain = ternary(
            compare(BinOp::StrictNeq, 1, "a"),
            ternary(
                compare(BinOp::StrictEq, 1, "b"),
                plain(K::Int(1)),
                plain(K::Int(2)),
            ),
            plain(K::Int(0)),
        );
        let (selector, cases, fallback) = lookup_selector_chain(&selector_chain, None).unwrap();

        assert!(matches!(selector.borrow().k, K::LocalReg { reg: 1, .. }));
        assert_eq!(fallback, 2);
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].0, 0);
        assert!(matches!(cases[0].1.borrow().k, K::Str { ref value, .. } if value == "a"));
        assert_eq!(cases[1].0, 1);
        assert!(matches!(cases[1].1.borrow().k, K::Str { ref value, .. } if value == "b"));
    }

    #[test]
    fn lookup_selector_fold_refuses_a_chain_that_changes_registers() {
        let selector_chain = ternary(
            compare(BinOp::StrictEq, 1, "a"),
            plain(K::Int(0)),
            ternary(
                compare(BinOp::StrictEq, 2, "b"),
                plain(K::Int(1)),
                plain(K::Int(2)),
            ),
        );
        let mut switched_object = selector_chain;
        let mut case_values = vec![plain(K::Int(0)), plain(K::Int(1)), plain(K::Default)];
        let original = case_values.clone();
        let mut values_mapping = vec![0, 1, 2];

        assert_eq!(
            fold_lookup_selector(
                &mut switched_object,
                &mut case_values,
                &mut values_mapping,
                None,
            ),
            None
        );
        assert!(matches!(switched_object.borrow().k, K::Ternary { .. }));
        assert!(case_values
            .iter()
            .zip(original.iter())
            .all(|(left, right)| super::super::equal::value_equals(left, right)));
    }

    #[test]
    fn switch_local_is_removed_only_when_reads_match_selector_chain() {
        let assigned_value = local(1);
        let set_local = item::mk(
            K::SetLocal {
                reg: 2,
                declaration: None,
                compound_value: None,
                compound_operator: None,
                ty: None,
                hide_value: false,
                caused_by_dup: false,
                directly_caused_by_dup: false,
            },
            Some(0),
            None,
            item::prec::PRIMARY,
            Some(assigned_value.clone()),
        );
        let output: Output = Rc::new(RefCell::new(vec![set_local]));
        let insn = |offset, name, values| crate::insn::Insn {
            offset,
            op: 0,
            name,
            values,
            targets: Vec::new(),
            next: offset + 1,
        };
        let insns = vec![
            insn(0, "setlocal2", Vec::new()),
            insn(1, "getlocal2", Vec::new()),
            insn(2, "getlocal2", Vec::new()),
            insn(3, "kill", vec![2]),
            insn(4, "lookupswitch", Vec::new()),
        ];

        let moved = take_single_use_switch_local(&insns, &output, 2, 2, 4).unwrap();

        assert!(super::super::equal::value_equals(&moved, &assigned_value));
        assert!(output.borrow().is_empty());
    }

    #[test]
    fn switch_local_is_kept_when_reassigned_inside_selector_chain() {
        let set_local = item::mk(
            K::SetLocal {
                reg: 2,
                declaration: None,
                compound_value: None,
                compound_operator: None,
                ty: None,
                hide_value: false,
                caused_by_dup: false,
                directly_caused_by_dup: false,
            },
            Some(0),
            None,
            item::prec::PRIMARY,
            Some(local(1)),
        );
        let output: Output = Rc::new(RefCell::new(vec![set_local]));
        let insn = |offset, name, values| crate::insn::Insn {
            offset,
            op: 0,
            name,
            values,
            targets: Vec::new(),
            next: offset + 1,
        };
        let insns = vec![
            insn(0, "setlocal2", Vec::new()),
            insn(1, "getlocal2", Vec::new()),
            insn(2, "setlocal2", Vec::new()),
            insn(3, "getlocal2", Vec::new()),
            insn(4, "lookupswitch", Vec::new()),
        ];

        assert!(take_single_use_switch_local(&insns, &output, 2, 2, 4).is_none());
        assert_eq!(output.borrow().len(), 1);
    }
}

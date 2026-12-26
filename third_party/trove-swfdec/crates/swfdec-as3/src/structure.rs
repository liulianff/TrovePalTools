//! Structure reconstruction: walks the CFG emitting if/else, loops and
//! linear statement runs, with a labeled-goto fallback for anything the
//! analysis cannot structure.

use std::collections::{HashMap, HashSet};

use crate::cfg::Cfg;
use crate::error::{As3Error, Result};
use crate::expr::{Expr, Stmt};
use crate::fold::BlockFold;
use swfdec_abc::Abc;

type SharedDecls = std::rc::Rc<std::cell::RefCell<std::collections::HashSet<usize>>>;

/// Result of decompiling one method body.
pub struct Body {
    pub stmts: Vec<Stmt>,
}

/// Decompiles a method body region starting at the CFG entry.
pub fn decompile(
    cfg: &Cfg,
    abc: &Abc,
    local_count: usize,
    members: &HashSet<String>,
    param_count: usize,
    declared: &SharedDecls,
    slot_names: &HashMap<u32, String>,
    static_receiver: Option<&str>,
) -> Result<Body> {
    decompile_from(
        cfg, abc, local_count, 0, &HashSet::new(), members, param_count, declared,
        slot_names, static_receiver,
    )
}

/// Variant with an explicit entry block (used for try fragments).
/// `skip` 中的块不参与折叠(handler 块由调用方单独折叠)。
pub fn decompile_from(
    cfg: &Cfg,
    abc: &Abc,
    local_count: usize,
    entry_block: usize,
    skip: &HashSet<usize>,
    members: &HashSet<String>,
    param_count: usize,
    declared: &SharedDecls,
    slot_names: &HashMap<u32, String>,
    static_receiver: Option<&str>,
) -> Result<Body> {
    let mut fold = BlockFold::new(abc, local_count);
    fold.static_receiver = static_receiver.map(str::to_owned);
    fold.members = members.clone();
    fold.param_count = param_count;
    fold.declared = std::rc::Rc::clone(declared);
    fold.slot_names = slot_names.clone();
    let (pidom, post_rpo_num) = cfg.post_idoms();
    let mut ctx = WalkCtx {
        cfg: &cfg,
        fold: &fold,
        pidom,
        post_rpo_num,
        emitted: HashSet::new(),
        active: HashSet::new(),
    };
    let idom = cfg.idoms();
    let loops = cfg.natural_loops(&idom);
    let loop_headers: HashSet<usize> = loops.iter().map(|(h, _)| *h).collect();

    let mut stmts = Vec::new();
    if entry_block == 0 {
        // registers 1..=param_count are the method's parameters — no
        // declarations (FFDec renders them as param1..paramN). Written
        // registers declare at their first assignment; only registers that
        // are read but never written hoist to the top.
        let mut written: HashSet<usize> = HashSet::new();
        for ins in &cfg.insns {
            if ins.name == "setlocal" {
                written.insert(ins.values[0] as usize);
            } else if let Some(rest) = ins.name.strip_prefix("setlocal") {
                if let Ok(r) = rest.parse::<usize>() {
                    written.insert(r);
                }
            }
        }
        for r in (param_count + 1)..local_count {
            if !written.contains(&r) {
                stmts.push(Stmt::VarDecl(r));
            }
        }
    }

    let mut stack = Vec::new();
    ctx.emit_region(
        entry_block,
        None,
        &HashSet::new(),
        &loop_headers,
        &idom,
        &mut stack,
        &mut stmts,
    )?;

    // Exception handlers: regions rooted at handler entry blocks. v1 keeps
    // them after the main flow with a comment (not merged into try syntax).
    if !cfg.exceptions.is_empty() {
        let mut handled: HashSet<usize> = HashSet::new();
        for (_s, _e, t) in &cfg.exceptions {
            let t_block = cfg.block_of_insn(*t);
            if ctx.emitted.contains(&t_block) || skip.contains(&t_block) || !handled.insert(t_block) {
                continue;
            }
            // buffer the handler: append only when the region folds cleanly
            let mut hstmts = vec![Stmt::Comment("catch handler".into())];
            let mut hstack = vec![Expr::Raw("__exception__".into())];
            if ctx
                .emit_region(
                    t_block,
                    None,
                    &HashSet::new(),
                    &loop_headers,
                    &idom,
                    &mut hstack,
                    &mut hstmts,
                )
                .is_ok()
            {
                stmts.append(&mut hstmts);
            } else {
                for b in hstmts.into_iter().skip(1) {
                    if let Stmt::Expr(_) = b {
                        continue;
                    }
                }
                handled.remove(&t_block); // blocks stay for the tail walk
            }
        }
    }

    // Any blocks still unreached (switch arms, tails): walk each as its own
    // region instead of folding sequentially (which underflows).
    let missed: Vec<usize> = (0..cfg.blocks.len())
        .filter(|b| !ctx.emitted.contains(b) && !skip.contains(b))
        .collect();
    if !missed.is_empty() {
        stmts.push(Stmt::Comment("unreachable / unstructured tail".into()));
        for &b in &missed {
            if ctx.emitted.contains(&b) {
                continue;
            }
            let mut tail_stack = Vec::new();
            ctx.emit_region(
                b,
                None,
                &HashSet::new(),
                &loop_headers,
                &idom,
                &mut tail_stack,
                &mut stmts,
            )?;
        }
    }

    Ok(Body { stmts })
}

struct WalkCtx<'a> {
    cfg: &'a Cfg,
    fold: &'a BlockFold<'a>,
    pidom: Vec<Option<usize>>,
    post_rpo_num: Vec<usize>,
    emitted: HashSet<usize>,
    /// Loop headers whose body region is currently being emitted; a jump
    /// back to one of them ends the region (loop back edge).
    active: HashSet<usize>,
}

impl<'a> WalkCtx<'a> {
    /// Folds one block's instructions into statements (branch condition is
    /// popped and returned separately when the block ends in a conditional).
    fn emit_block_stmts(
        &mut self,
        b: usize,
        stack: &mut Vec<Expr>,
        stmts: &mut Vec<Stmt>,
    ) -> Result<Option<Expr>> {
        let blk = &self.cfg.blocks[b];
        // the branch instruction is folded last so the condition can be
        // captured separately
        let ends_with_conditional = {
            let last = &self.cfg.insns[blk.end - 1];
            // lookupswitch is reconstructed by the caller (multi-way arms);
            // folding its "condition" here would error out.
            last.is_conditional() && !last.is_jump() && last.name != "lookupswitch"
        };
        let fold_end = if ends_with_conditional {
            blk.end - 1
        } else {
            blk.end
        };

        self.fold
            .fold(&self.cfg.insns, blk.start, fold_end, stack, stmts)?;

        if ends_with_conditional {
            // fold the conditional: pop the comparison operands into a cond
            let cond_ins = &self.cfg.insns[blk.end - 1];
            let cond = self.fold_condition(cond_ins, stack)?;
            Ok(Some(cond))
        } else {
            Ok(None)
        }
    }

    /// Folds a conditional branch instruction into its condition expression.
    /// The branch is TAKEN when the condition evaluates to true.
    fn fold_condition(&self, ins: &crate::insn::Insn, stack: &mut Vec<Expr>) -> Result<Expr> {
        let pop = |s: &mut Vec<Expr>| -> Result<Expr> {
            s.pop().ok_or_else(|| As3Error::BadCode(format!(
                "stack underflow at branch offset {}",
                ins.offset
            )))
        };
        Ok(match ins.name {
            "iftrue" => pop(stack)?,
            "iffalse" => Expr::UnOp("!", Box::new(pop(stack)?)),
            "ifeq" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp("==", Box::new(a), Box::new(b))
            }
            "ifne" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp("!=", Box::new(a), Box::new(b))
            }
            "iflt" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp("<", Box::new(a), Box::new(b))
            }
            "ifle" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp("<=", Box::new(a), Box::new(b))
            }
            "ifgt" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp(">", Box::new(a), Box::new(b))
            }
            "ifge" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp(">=", Box::new(a), Box::new(b))
            }
            "ifstricteq" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp("===", Box::new(a), Box::new(b))
            }
            "ifstrictne" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::BinOp("!==", Box::new(a), Box::new(b))
            }
            // negated comparisons
            "ifnge" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::UnOp("!", Box::new(Expr::BinOp(">=", Box::new(a), Box::new(b))))
            }
            "ifngt" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::UnOp("!", Box::new(Expr::BinOp(">", Box::new(a), Box::new(b))))
            }
            "ifnle" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::UnOp("!", Box::new(Expr::BinOp("<=", Box::new(a), Box::new(b))))
            }
            "ifnlt" => {
                let b = pop(stack)?;
                let a = pop(stack)?;
                Expr::UnOp("!", Box::new(Expr::BinOp("<", Box::new(a), Box::new(b))))
            }
            other => {
                return Err(As3Error::Unsupported(format!(
                    "conditional opcode {other} at {}",
                    ins.offset
                )))
            }
        })
    }

    /// Emits the region reachable from `start` until any block in `stops`
    /// (exclusive). Recurses for ifs and loops.
    fn emit_region(
        &mut self,
        start: usize,
        stop: Option<usize>,
        extra_stops: &HashSet<usize>,
        loop_headers: &HashSet<usize>,
        idom: &[Option<usize>],
        stack: &mut Vec<Expr>,
        stmts: &mut Vec<Stmt>,
    ) -> Result<()> {
        let mut cur = Some(start);
        while let Some(b) = cur {
            if b >= self.cfg.blocks.len() {
                break;
            }
            if self.emitted.contains(&b) {
                break;
            }
            if self.active.contains(&b) && b != start {
                // jump back to the loop header: back edge, region ends
                break;
            }
            if Some(b) == stop || extra_stops.contains(&b) {
                break;
            }

            // loop header? emit a while-loop for its natural loop — except
            // when emit_loop dispatched us to walk this header's own region
            if loop_headers.contains(&b) && !(self.active.contains(&b) && b == start) {
                cur = self.emit_loop(b, loop_headers, idom, stack, stmts)?;
                continue;
            }

            self.emitted.insert(b);
            let cond = self.emit_block_stmts(b, stack, stmts)?;

            let last = &self.cfg.insns[self.cfg.blocks[b].end - 1];
            if last.is_terminator() && !last.is_conditional() {
                if last.is_jump() {
                    // jump: keep walking to its target BLOCK (index.get gives
                    // an instruction index — convert before use)
                    let t = last
                        .target()
                        .and_then(|t| self.cfg.index.get(&t))
                        .and_then(|ti| {
                            self.cfg
                                .blocks
                                .iter()
                                .position(|blk| *ti >= blk.start && *ti < blk.end)
                        });
                    let mut next = t.filter(|t| !self.emitted.contains(t));
                    // jumping into a loop latch → enter at the loop header
                    // instead so the while-shape is recognized
                    if let Some(tt) = next {
                        for &hh in loop_headers {
                            if !self.emitted.contains(&hh)
                                && !self.active.contains(&hh)
                                && self.is_loop_latch(hh, tt)
                            {
                                next = Some(hh);
                                break;
                            }
                        }
                    }
                    cur = next;
                    continue;
                }
                // return/throw: block ended the flow
                break;
            }

            // lookupswitch → native switch over the case targets
            if last.name == "lookupswitch" {
                if last.targets.is_empty() {
                    // Decode produced no resolvable targets: keep the flow
                    // going past the instruction instead of indexing empty.
                    let fall = self.cfg.index.get(&last.next).copied();
                    cur = fall.filter(|t| !self.emitted.contains(t));
                    continue;
                }
                let subject = stack.pop().ok_or_else(|| {
                    As3Error::BadCode(format!("switch underflow at {}", last.offset))
                })?;
                let target_blocks: Vec<usize> = last
                    .targets
                    .iter()
                    .map(|t| self.cfg.block_of_insn(*t))
                    .collect();
                // targets[0] = default; targets[1..] = case 0..N in order
                let default_block = target_blocks[0];

                let join = target_blocks
                    .iter()
                    .fold(self.cfg.blocks.len().saturating_sub(1), |acc, &tb| {
                        self.cfg.common_pdom(&self.pidom, &self.post_rpo_num, acc, tb)
                    });
                let mut stops = HashSet::new();
                stops.insert(join);

                // fold each distinct case body; cases sharing a target are
                // grouped (fallthrough labels)
                let mut cases: Vec<(i64, Vec<Stmt>)> = Vec::new();
                for (k, case_target) in last.targets[1..].iter().enumerate() {
                    let cb = self.cfg.block_of_insn(*case_target);
                    if cb == join {
                        continue;
                    }
                    // same target as the previous case → fallthrough label
                    if let Some((_, prev)) = cases.last() {
                        if prev_is_target(prev, cb, &last.targets[1..], k, &self.cfg) {
                            cases.push((k as i64, Vec::new()));
                            continue;
                        }
                    }
                    let mut arm = Vec::new();
                    let mut arm_stack = stack.clone();
                    if self
                        .emit_region(
                            cb,
                            Some(join),
                            &stops,
                            loop_headers,
                            idom,
                            &mut arm_stack,
                            &mut arm,
                        )
                        .is_err()
                    {
                        arm.push(Stmt::Comment(format!(
                            "case {} body could not be fully decompiled",
                            k
                        )));
                    }
                    cases.push((k as i64, arm));
                }

                // default arm: folds to the join unless it carries code
                let mut default_arm: Option<Vec<Stmt>> = None;
                if default_block != join && !self.emitted.contains(&default_block) {
                    let mut def = Vec::new();
                    let mut def_stack = stack.clone();
                    if self
                        .emit_region(
                            default_block,
                            Some(join),
                            &stops,
                            loop_headers,
                            idom,
                            &mut def_stack,
                            &mut def,
                        )
                        .is_ok()
                        && !def.is_empty()
                    {
                        default_arm = Some(def);
                    }
                }

                stmts.push(Stmt::Switch {
                    subject,
                    cases,
                    default: default_arm,
                });
                if self.emitted.contains(&join) || join >= self.cfg.blocks.len() {
                    cur = None;
                } else {
                    cur = Some(join);
                }
                continue;
            }

            if let Some((t, f)) = self.cfg.blocks[b].branch_pair(&self.cfg.insns, &self.cfg.index) {
                let t_block = self.cfg.block_of_insn(t);
                let f_block = self.cfg.block_of_insn(f);
                let cond = cond.expect("conditional block has a condition");

                // FFDec orientation: `if(<negated cond>) { fallthrough }`,
                // with the branch target as the else arm.
                let cond = crate::expr::negate(cond);
                let (then_block, else_block) = (f_block, t_block);

                // loop exit special case: header guard handled in emit_loop
                let join = self.cfg.common_pdom(&self.pidom, &self.post_rpo_num, t_block, f_block);
                let mut stops = HashSet::new();
                stops.insert(join);

                let mut then_body = Vec::new();
                let mut else_body = Vec::new();
                // per-arm stack exits for the join-point phi merge
                let mut t_top: Option<Expr> = None;
                let mut f_top: Option<Expr> = None;

                let t_emits = then_block != join && !self.emitted.contains(&then_block);
                let f_emits = else_block != join && !self.emitted.contains(&else_block);

                if !t_emits && !f_emits {
                    // degenerate: both edges go straight to the join
                    stmts.push(Stmt::If {
                        cond,
                        then_body: vec![],
                        else_body: vec![],
                    });
                    cur = Some(join);
                    continue;
                }

                if t_emits {
                    let mut arm_stack = stack.clone();
                    self.emit_region(
                        then_block,
                        Some(join),
                        &stops,
                        loop_headers,
                        idom,
                        &mut arm_stack,
                        &mut then_body,
                    )?;
                    if arm_stack.len() == stack.len() + 1 {
                        t_top = Some(arm_stack.remove(stack.len()));
                    }
                }
                if f_emits {
                    let mut arm_stack = stack.clone();
                    self.emit_region(
                        else_block,
                        Some(join),
                        &stops,
                        loop_headers,
                        idom,
                        &mut arm_stack,
                        &mut else_body,
                    )?;
                    if arm_stack.len() == stack.len() + 1 {
                        f_top = Some(arm_stack.remove(stack.len()));
                    }
                }
                // stack phi: both arms left exactly one extra value → the
                // join consumes a ternary (`cond ? a : b`, FFDec TernaryItem)
                match (t_top, f_top) {
                    (Some(tv), Some(fv)) => {
                        if tv == fv {
                            stack.push(tv);
                        } else {
                            stack.push(Expr::Ternary(
                                Box::new(cond.clone()),
                                Box::new(tv),
                                Box::new(fv),
                            ));
                        }
                    }
                    _ => {}
                }

                // FFDec prefers the early-return arm as the `then` branch
                if !ends_with_return(&then_body) && ends_with_return(&else_body) {
                    let flipped_cond = crate::expr::negate(cond);
                    stmts.push(Stmt::If {
                        cond: flipped_cond,
                        then_body: else_body,
                        else_body: then_body,
                    });
                    cur = Some(join);
                    continue;
                }

                stmts.push(Stmt::If {
                    cond,
                    then_body,
                    else_body,
                });
                cur = Some(join);
                continue;
            }

            // plain fallthrough
            let next = self.cfg.blocks[b]
                .succs
                .first()
                .copied();
            cur = next.filter(|n| !self.emitted.contains(n));
        }
        Ok(())
    }

    /// Emits `while (…) { body }` for the natural loop whose header is `h`.
    /// Handles both shapes: a guard in the header (while-test) and the
    /// jump-to-condition shape where the back-edge lives in a latch block
    /// (`jump cond; label body; …; iflt header`). Returns the loop's exit
    /// block so the caller can continue after the loop.
    fn emit_loop(
        &mut self,
        h: usize,
        loop_headers: &HashSet<usize>,
        idom: &[Option<usize>],
        stack: &mut Vec<Expr>,
        stmts: &mut Vec<Stmt>,
    ) -> Result<Option<usize>> {
        // find the loop's members via natural_loops
        let loops = self.cfg.natural_loops(idom);
        let Some((_, members)) = loops.iter().find(|(header, _)| *header == h) else {
            return Err(As3Error::Unsupported("loop without members".into()));
        };
        let member_set: HashSet<usize> = members.iter().copied().collect();

        // latch: a member ending in a conditional whose taken edge returns
        // to the header (jump-to-condition shape)
        let latch = member_set.iter().copied().find(|&m| {
            m != h
                && self
                    .cfg
                    .blocks[m]
                    .branch_pair(&self.cfg.insns, &self.cfg.index)
                    .is_some_and(|(t, _)| self.cfg.block_of_insn(t) == h)
        });

        if let Some(latch) = latch {
            // ---- do-while (jump-to-condition) ----
            let (_lt, lf) = self
                .cfg
                .blocks[latch]
                .branch_pair(&self.cfg.insns, &self.cfg.index)
                .expect("latch checked");
            let exit_block = self.cfg.block_of_insn(lf);
            // the latch condition continues the loop when true
            let mut dummy = Vec::new();
            let mut latch_stack = stack.clone();
            let cond = self
                .emit_block_stmts(latch, &mut latch_stack, &mut dummy)?
                .unwrap_or(Expr::True);
            // the header walks as a full structured region (inner ifs
            // included); jumps back to it end the region via `active`
            self.emitted.insert(latch);
            self.active.insert(h);
            let mut body = Vec::new();
            let mut body_stack = stack.clone();
            self.emit_region(
                h,
                Some(latch),
                &member_set,
                loop_headers,
                idom,
                &mut body_stack,
                &mut body,
            )?;
            self.active.remove(&h);
            self.emitted.insert(h);
            stmts.push(Stmt::While { cond, body });
            let exit = Some(exit_block).filter(|e| !self.emitted.contains(e));
            return Ok(exit);
        }

        // ---- while-test-at-top shape ----
        self.emitted.insert(h);

        // exit = the successor of the header that is outside the loop
        let exit = self.cfg.blocks[h]
            .succs
            .iter()
            .copied()
            .find(|s| !member_set.contains(s));
        let body_entry = self.cfg.blocks[h]
            .succs
            .iter()
            .copied()
            .find(|s| member_set.contains(s) && *s != h);

        // does the header end with a guard whose false edge leaves the loop?
        let guard_cond = self.emit_block_stmts(h, stack, stmts)?;
        let guard_is_exit = guard_cond.is_some()
            && exit.is_some()
            && self
                .cfg
                .blocks[h]
                .branch_pair(&self.cfg.insns, &self.cfg.index)
                .is_some_and(|(_t, f)| f == exit.unwrap_or(usize::MAX));

        let body = if let (Some(entry), true) = (body_entry, guard_is_exit) {
            let mut body_stmts = Vec::new();
            let mut body_stack = stack.clone();
            self.emit_region(
                entry,
                Some(h),
                &member_set,
                loop_headers,
                idom,
                &mut body_stack,
                &mut body_stmts,
            )?;
            body_stmts
        } else {
            // walk the whole loop body without a structured guard
            let mut body_stmts = Vec::new();
            if let Some(entry) = body_entry {
                self.emit_region(
                    entry,
                    Some(h),
                    &member_set,
                    loop_headers,
                    idom,
                    &mut stack.clone(),
                    &mut body_stmts,
                )?;
            }
            body_stmts
        };

        // invert the guard when the false edge exits: while (cond) { … }
        let cond = if guard_is_exit {
            guard_cond.expect("guard checked")
        } else {
            Expr::True
        };
        // `iffalse` branches when the condition is false; the false edge exits
        // → while (cond). `iftrue` branches when true — its false edge exits →
        // while (!cond).
        let cond = if guard_is_exit {
            // the TRUE edge exited the loop → invert the guard
            let (t, _f) = self
                .cfg
                .blocks[h]
                .branch_pair(&self.cfg.insns, &self.cfg.index)
                .expect("guard checked");
            if exit == Some(self.cfg.block_of_insn(t)) {
                Expr::UnOp("!", Box::new(cond))
            } else {
                cond
            }
        } else {
            cond
        };

        stmts.push(Stmt::While { cond, body });
        Ok(exit.filter(|e| !self.emitted.contains(e)))
    }

    /// True when `m` ends in a conditional branch whose taken edge returns
    /// to the loop header `h` (the back-edge of a jump-to-condition loop).
    fn is_loop_latch(&self, h: usize, m: usize) -> bool {
        m != h
            && self
                .cfg
                .blocks[m]
                .branch_pair(&self.cfg.insns, &self.cfg.index)
                .is_some_and(|(t, _)| self.cfg.block_of_insn(t) == h)
    }

    /// Continues the walk after a loop: the header's exit block, if any.
    fn loop_exit_after(
        &mut self,
        h: usize,
        _stack: &mut Vec<Expr>,
        _stmts: &mut Vec<Stmt>,
    ) -> Result<Option<usize>> {
        let exit = self.cfg.blocks[h]
            .succs
            .iter()
            .copied()
            .find(|s| self.cfg.blocks[*s].start != self.cfg.blocks[h].start);
        Ok(exit.filter(|e| !self.emitted.contains(e)))
    }
}




/// True when case k's target block equals the previous case's target block
/// (shared target → consecutive fallthrough labels in the switch render).
fn prev_is_target(
    prev_body: &[Stmt],
    cb: usize,
    case_targets: &[usize],
    k: usize,
    cfg: &Cfg,
) -> bool {
    if k == 0 {
        return false;
    }
    let prev_k = k - 1;
    cfg.block_of_insn(case_targets[prev_k]) == cb
}

/// Has the region starting at `start` already been fully emitted?
/// (used to skip lead-ins whose blocks the main walk covered)
pub fn region_done(cfg: &Cfg, start: usize, stop: usize) -> bool {
    if start >= cfg.blocks.len() {
        return true;
    }
    // quick path: the start block flows into the stop without branches,
    // and none of the range was emitted — caller decides; here we only
    // report whether start >= stop
    start >= stop
}

/// decompile_from with an explicit stop block (exception-range segments).
/// Emits into `out` instead of returning a Body.
#[allow(clippy::too_many_arguments)]
pub fn decompile_from_stopped(
    cfg: &Cfg,
    abc: &Abc,
    local_count: usize,
    entry_block: usize,
    stop_block: usize,
    skip: &HashSet<usize>,
    members: &HashSet<String>,
    param_count: usize,
    declared: &SharedDecls,
    slot_names: &std::collections::HashMap<u32, String>,
    out: &mut Vec<Stmt>,
) -> Result<()> {
    let mut fold = BlockFold::new(abc, local_count);
    fold.members = members.clone();
    fold.param_count = param_count;
    fold.declared = std::rc::Rc::clone(declared);
    fold.slot_names = slot_names.clone();
    let (pidom, post_rpo_num) = cfg.post_idoms();
    let mut ctx = WalkCtx {
        cfg: &cfg,
        fold: &fold,
        pidom,
        post_rpo_num,
        emitted: HashSet::new(),
        active: HashSet::new(),
    };
    let idom = cfg.idoms();
    let loops = cfg.natural_loops(&idom);
    let loop_headers: HashSet<usize> = loops.iter().map(|(h, _)| *h).collect();

    let mut stmts = Vec::new();
    ctx.emit_region(
        entry_block,
        Some(stop_block),
        &HashSet::new(),
        &loop_headers,
        &idom,
        &mut Vec::new(),
        &mut stmts,
    )?;
    out.extend(stmts);
    Ok(())
}

/// Does this statement list end in a `return`? (FFDec early-return arm
/// preference for if/else orientation.)
fn ends_with_return(stmts: &[Stmt]) -> bool {
    matches!(stmts.last(), Some(Stmt::Return(_)))
}

/// Folds a handler region with an explicit initial value stack (the thrown
/// object). Used by the try/catch composer; handler blocks are skipped in
/// the main flow via the caller's `skip` set.
pub fn decompile_handler(
    cfg: &Cfg,
    abc: &Abc,
    local_count: usize,
    entry_block: usize,
    stop_block: usize,
    skip: &HashSet<usize>,
    stack: &mut Vec<crate::expr::Expr>,
    out_stmts: &mut Vec<Stmt>,
    members: &HashSet<String>,
    param_count: usize,
    declared: &SharedDecls,
    slot_names: &HashMap<u32, String>,
) -> Result<()> {
    let mut fold = BlockFold::new(abc, local_count);
    fold.members = members.clone();
    fold.param_count = param_count;
    fold.declared = std::rc::Rc::clone(declared);
    fold.slot_names = slot_names.clone();
    let (pidom, post_rpo_num) = cfg.post_idoms();
    let mut ctx = WalkCtx {
        cfg: &cfg,
        fold: &fold,
        pidom,
        post_rpo_num,
        emitted: HashSet::new(),
        active: HashSet::new(),
    };
    let idom = cfg.idoms();
    let loops = cfg.natural_loops(&idom);
    let loop_headers: HashSet<usize> = loops.iter().map(|(h, _)| *h).collect();

    ctx.emit_region(
        entry_block,
        Some(stop_block),
        &HashSet::new(),
        &loop_headers,
        &idom,
        stack,
        out_stmts,
    )?;
    let _ = skip;
    Ok(())
}

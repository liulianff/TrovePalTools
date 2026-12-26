//! ActionScript 3 source-level decompilation over the swfdec-abc data
//! model: bytecode → CFG → expression folding → structured statements →
//! class skeletons.

pub mod cfg;
pub mod classgen;
pub mod error;
pub mod expr;
pub mod expr_fmt;
pub mod fd;
pub mod fold;
pub mod insn;
pub mod structure;

pub use error::{As3Error, Result};

use swfdec_abc::{Abc, MethodBody};

/// Decompiles one method body into statements (no class wrapper).
/// Method bodies containing try/catch compose into a `Stmt::Try`.
/// `members` lists the enclosing class's trait names — references to them
/// render as `this.Name` (FFDec dialect).
/// (prologue end, catch body end) byte offsets for a catch handler at
/// `target`. ASC-style handlers start with scope restores, `newcatch`, the
/// catch scope pushed in scope, and `setslot <var>` storing the caught
/// exception into the catch scope — all absorbed into `catch(var:type)` by
/// FFDec. The body ends at the popscope dropping below the scope level the
/// prologue established (FFDec walkCatchParts scopepos rule); without a
/// newcatch (swftools-style) the fallback cuts after the first setlocal and
/// the region runs to the first popscope below the entry depth.
fn catch_body_span(code: &[u8], target: u32) -> Option<(usize, usize)> {
    let insns = crate::insn::decode_insns(code).ok()?;
    let start = insns.iter().position(|i| i.offset == target as usize)?;
    let end = (start + 48).min(insns.len());
    let mut saw_newcatch = false;
    let mut prologue: Option<usize> = None;
    let mut fallback_setlocal: Option<usize> = None;
    for ins in &insns[start..end] {
        match ins.name {
            "newcatch" => saw_newcatch = true,
            "nop" | "debugline" | "debugfile" | "jump" => {}
            "setslot" if saw_newcatch => {
                prologue = Some(ins.next);
                break;
            }
            "setlocal" | "setlocal0" | "setlocal1" | "setlocal2" | "setlocal3"
                if !saw_newcatch && fallback_setlocal.is_none() =>
            {
                fallback_setlocal = Some(ins.next);
            }
            _ => {}
        }
    }
    let prologue_end = prologue.or(fallback_setlocal)?;
    // scope walk from the handler entry: the VM resets the scope stack when
    // dispatching to a handler, so depth starts at 0; the catch body lives at
    // the depth the prologue's pushscope reached and ends at the popscope
    // dropping below that level
    let mut depth: i32 = 0;
    let mut level: Option<i32> = None;
    for ins in &insns[start..] {
        match ins.name {
            "pushscope" => depth += 1,
            "popscope" => depth -= 1,
            _ => {}
        }
        if ins.next == prologue_end {
            level = Some(depth);
        } else if let Some(l) = level {
            if depth < l {
                return Some((prologue_end, ins.offset));
            }
        }
    }
    Some((prologue_end, usize::MAX))
}

pub fn decompile_stmts(
    abc: &Abc,
    body: &MethodBody,
    members: &std::collections::HashSet<String>,
    param_count: usize,
    is_initializer: bool,
) -> Result<Vec<crate::expr::Stmt>> {
    decompile_stmts_with_static_receiver(abc, body, members, param_count, is_initializer, None)
}

pub(crate) fn decompile_stmts_with_static_receiver(
    abc: &Abc,
    body: &MethodBody,
    members: &std::collections::HashSet<String>,
    param_count: usize,
    is_initializer: bool,
    static_receiver: Option<&str>,
) -> Result<Vec<crate::expr::Stmt>> {
    let exc: Vec<(u32, u32, u32)> = body
        .exceptions
        .iter()
        .map(|e| (e.start, e.end, e.target))
        .collect();
    // split each catch handler after its newcatch..setslot prologue and at
    // the end-of-body popscope (FFDec getThrowStates/walkCatchParts): the
    // scope restores, the catch scope creation, the caught-exception store
    // and everything past the catch body never print inside the catch
    let mut handler_leaders: Vec<usize> = Vec::new();
    for e in &body.exceptions {
        if let Some((p, b)) = catch_body_span(&body.code, e.target) {
            handler_leaders.push(p);
            if b != usize::MAX {
                handler_leaders.push(b);
            }
        }
    }
    let cfg = cfg::Cfg::build(&body.code, &exc, &handler_leaders)?;
    let local_count = body.local_count as usize;
    let declared: std::rc::Rc<std::cell::RefCell<std::collections::HashSet<usize>>> =
        std::rc::Rc::new(std::cell::RefCell::new(std::collections::HashSet::new()));

    // Activation scope (newactivation): body traits are the method's named
    // locals; declarations are folded from the first assignment in body
    // order by fold_activation_inits.
    let mut slot_names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let mut slot_types: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut slot_order: Vec<String> = Vec::new();
    let mut traits_sorted: Vec<&swfdec_abc::model::Trait> = body.traits.iter().collect();
    traits_sorted.sort_by_key(|t| match &t.data {
        swfdec_abc::model::TraitData::Slot { slot_id, .. } => *slot_id,
        _ => u32::MAX,
    });
    for t in &traits_sorted {
        if let swfdec_abc::model::TraitData::Slot { slot_id, type_index, .. } = &t.data {
            let name = abc
                .pool
                .multiname(t.name)
                .and_then(|mn| abc.pool.string(mn.name))
                .unwrap_or("unknown")
                .to_string();
            let ty = match (*type_index).cmp(&1) {
                std::cmp::Ordering::Less => "*".to_string(),
                _ => match abc.pool.multiname(*type_index) {
                Some(mn) => {
                    let n = abc.pool.string(mn.name).unwrap_or("*").to_string();
                    if mn.kind == 0x07 {
                        let pkg = abc
                            .pool
                            .namespace(mn.ns)
                            .and_then(|ns| abc.pool.string(ns.name))
                            .unwrap_or("");
                        if pkg.is_empty() {
                            n
                        } else {
                            format!("{pkg}.{n}")
                        }
                    } else {
                        n
                    }
                }
                    None => "*".to_string(),
                },
            };
            slot_names.insert(*slot_id, name.clone());
            slot_types.insert(name.clone(), ty);
            slot_order.push(name);
        }
    }

    let mut stmts = if !cfg.exceptions.is_empty() {
        decompile_with_exceptions(abc, body, &cfg, local_count, members, param_count, &declared, &slot_names, is_initializer)?
    } else {
        // Register zero is the owning class for ordinary static methods,
        // unless bytecode overwrites it; do not infer an owner after a write.
        let static_receiver = static_receiver.filter(|_| !cfg.insns.iter().any(|ins| {
            match ins.name {
                "setlocal0" => true,
                "setlocal" | "kill" | "inclocal" | "inclocal_i" | "declocal" | "declocal_i" =>
                    ins.values.first() == Some(&0),
                "inclocal_p" | "declocal_p" | "hasnext2" => ins.values.contains(&0),
                _ => false,
            }
        }));
        structure::decompile(
            &cfg, abc, local_count, members, param_count, &declared, &slot_names, static_receiver,
        )?.stmts
    };
    // FFDec never emits unreachable statements. A mid-function top-level
    // `return;` is structural residue (a try range or join block folded at
    // the wrong nesting already emitted its content in the live flow); the
    // statements after it duplicate or misplace that flow — and a super()
    // among them trips AS3 error 1201 in constructors. Truncate.
    if let Some(pos) = stmts
        .iter()
        .position(|s| matches!(s, crate::expr::Stmt::Return(None)))
    {
        stmts.truncate(pos);
    }
    // FFDec omits the implicit trailing `return;` of void methods. Degenerate
    // no-op ifs (empty both arms) don't block the strip.
    while let Some(last) = stmts.last() {
        match last {
            crate::expr::Stmt::Return(None) => {
                stmts.pop();
            }
            crate::expr::Stmt::Comment(_) => {
                stmts.pop();
            }
            crate::expr::Stmt::If {
                then_body: t,
                else_body: e,
                ..
            } if t.is_empty() && e.is_empty() => {
                stmts.pop();
            }
            _ => break,
        }
    }
    // FFDec renders hasnext2 loops as for-each.
    convert_foreach(&mut stmts);
    // FFDec ConvertData for activation scopes: the first assignment to an
    // activation slot folds into its declaration and leaves the body
    // (var result:Array = null; / var appLocales:Array = param1;)
    fold_activation_inits(&mut stmts, &slot_types, &slot_order, is_initializer);

    // FFDec hoists locals first assigned inside branches/loops to the method
    // top with a type default (`var _loc4_:Number = NaN;`).
    let mut hoisted: Vec<crate::expr::Stmt> = Vec::new();
    let mut seen_named: std::collections::HashSet<String> = std::collections::HashSet::new();
    hoist_nested_decls(&mut stmts, 0, &mut hoisted, &slot_types, &mut seen_named);
    if !hoisted.is_empty() {
        // named declarations follow the activation slot order (FFDec
        // writes i, j, k, locale, …); locals keep their relative order
        let rank = |n: &String| -> usize {
            slot_order
                .iter()
                .position(|x| x == n)
                .unwrap_or(usize::MAX.saturating_sub(1))
        };
        hoisted.sort_by_key(|d| match d {
            crate::expr::Stmt::VarDeclNamed { name, .. } => rank(name),
            _ => usize::MAX,
        });
        hoisted.extend(stmts);
        stmts = hoisted;
    }
    Ok(stmts)
}

/// Moves `LocalDecl`s declared at branch/loop depth to the method top,
/// replacing their (first-assignment) init with the type default. Locals
/// with side-effecting initializers stay in place.
fn hoist_nested_decls(
    stmts: &mut Vec<crate::expr::Stmt>,
    depth: usize,
    out: &mut Vec<crate::expr::Stmt>,
    slot_types: &std::collections::HashMap<String, String>,
    seen_named: &mut std::collections::HashSet<String>,
) {
    use crate::expr::{Expr, Stmt};
    let mut i = 0;
    while i < stmts.len() {
        let hoist_this = match &stmts[i] {
            Stmt::LocalDecl { ty, init, .. } if depth > 0 => {
                let side_effect_free = match init {
                    None => true,
                    Some(e) => !matches!(
                        e,
                        Expr::Call(..) | Expr::Construct(..) | Expr::NewExpr(..) | Expr::CallSuper(..)
                    ),
                };
                if side_effect_free {
                    Some(ty.clone())
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(ty) = hoist_this {
            let r = match &stmts[i] {
                Stmt::LocalDecl { r, .. } => *r,
                _ => unreachable!(),
            };
            // untyped locals hoist bare ()
            let init = if ty == "*" {
                None
            } else {
                let def = match ty.as_str() {
                    "Number" => Expr::Double("NaN".to_string()),
                    "int" | "uint" => Expr::Int(0),
                    "Boolean" => Expr::False,
                    _ => Expr::Null,
                };
                Some(def)
            };
            out.push(Stmt::LocalDecl {
                r,
                ty,
                init,
            });
            stmts.remove(i);
            continue;
        }
        match &mut stmts[i] {
            Stmt::If { then_body, else_body, .. } => {
                hoist_nested_decls(then_body, depth + 1, out, slot_types, seen_named);
                hoist_nested_decls(else_body, depth + 1, out, slot_types, seen_named);
            }
            // named (activation) locals first assigned inside branches hoist
            // to the top with the type default (FFDec: typed → `= false`,
            // untyped `*` → bare `var height:*;`)
            Stmt::Expr(Expr::BinOp("=", t, _)) if depth > 0 => {
                if let Expr::Name(n) = &**t {
                    if slot_types.contains_key(n) && !seen_named.contains(n) {
                        seen_named.insert(n.clone());
                        let ty = slot_types.get(n).cloned().unwrap_or_else(|| "*".into());
                        let init = match ty.as_str() {
                            "*" => None,
                            "Number" => Some(Expr::Double("NaN".to_string())),
                            "int" | "uint" => Some(Expr::Int(0)),
                            "Boolean" => Some(Expr::False),
                            _ => Some(Expr::Null),
                        };
                        out.push(Stmt::VarDeclNamed {
                            name: n.clone(),
                            ty,
                            init,
                        });
                    }
                }
            }
            Stmt::While { body, .. } => {
                hoist_nested_decls(body, depth + 1, out, slot_types, seen_named);
            }
            Stmt::Switch { cases, default, .. } => {
                for (_, b) in cases {
                    hoist_nested_decls(b, depth + 1, out, slot_types, seen_named);
                }
                if let Some(d) = default {
                    hoist_nested_decls(d, depth + 1, out, slot_types, seen_named);
                }
            }
            Stmt::Try { try_body, catches } => {
                hoist_nested_decls(try_body, depth + 1, out, slot_types, seen_named);
                for (_, _, body) in catches {
                    hoist_nested_decls(body, depth + 1, out, slot_types, seen_named);
                }
            }
            _ => {}
        }
        i += 1;
    }
}

#[test]
fn legacy_static_construct_uses_the_owning_class_not_this() {
    let abc = Abc::default();
    // getlocal0; pushbyte 7; construct 1; returnvalue
    let body = MethodBody {
        method: 0, max_stack: 2, local_count: 1, init_scope_depth: 0, max_scope_depth: 0,
        code: vec![0xd0, 0x24, 7, 0x42, 1, 0x48], exceptions: vec![], traits: vec![],
    };
    let render = |owner| {
        let stmts = decompile_stmts_with_static_receiver(
            &abc, &body, &std::collections::HashSet::new(), 0, false, owner,
        ).unwrap();
        let mut rendered = String::new();
        crate::expr::render_stmts(&mut rendered, &stmts, 0);
        rendered
    };
    assert_eq!(render(Some("Fixture")), "return new Fixture(7);\n");
    assert_eq!(render(None), "return new this(7);\n");
}

/// Decompiles one method body into AS3 statement lines (no class wrapper).
pub fn decompile_method(abc: &Abc, body: &MethodBody) -> Result<String> {
    let members = std::collections::HashSet::new();
    let stmts = decompile_stmts(abc, body, &members, 0, false)?;
    let mut out = String::new();
    crate::expr::render_stmts(&mut out, &stmts, 0);
    Ok(out)
}

/// Try/catch composition (FFDec XFLConverter style): the flow is segmented
/// by exception ranges — linear statements before/after each range, one
/// `Stmt::Try` per exception_info with its own handler fold.
fn decompile_with_exceptions(
    abc: &Abc,
    body: &MethodBody,
    cfg: &cfg::Cfg,
    local_count: usize,
    members: &std::collections::HashSet<String>,
    param_count: usize,
    declared: &std::rc::Rc<std::cell::RefCell<std::collections::HashSet<usize>>>,
    slot_names: &std::collections::HashMap<u32, String>,
    is_initializer: bool,
) -> Result<Vec<crate::expr::Stmt>> {
    use std::collections::HashSet;

    let mut excs: Vec<&swfdec_abc::model::ExceptionInfo> = body.exceptions.iter().collect();
    excs.sort_by_key(|e| e.start);

    // handler entry blocks — excluded from every linear region
    let mut skip: HashSet<usize> = HashSet::new();
    for e in &excs {
        let block = cfg.block_of_insn(
            cfg.index.get(&(e.target as usize)).copied().unwrap_or(0),
        );
        skip.insert(block);
    }

    let mut out: Vec<crate::expr::Stmt> = Vec::new();
    let mut cursor = 0usize;

    for e in &excs {
        let start_b = cfg
            .block_of_insn(cfg.index.get(&(e.start as usize)).copied().unwrap_or(0));
        let end_b = cfg
            .block_of_insn(cfg.index.get(&(e.end as usize)).copied().unwrap_or(0));
        let (handler_ip, catch_end) =
            catch_body_span(&body.code, e.target).unwrap_or((e.target as usize, usize::MAX));
        let handler_b = cfg
            .block_of_insn(cfg.index.get(&handler_ip).copied().unwrap_or(0));
        let stop_b = cfg
            .block_of_insn(cfg.index.get(&catch_end).copied().unwrap_or(cfg.blocks.len()));

        // linear lead-in up to the try range
        if !structure::region_done(cfg, cursor, start_b) {
            let mut pre = Vec::new();
            structure::decompile_from_stopped(
                cfg, abc, local_count, cursor, start_b, &skip, members, param_count,
                declared, slot_names, &mut pre,
            )?;
            out.extend(pre);
        }

        // try body: start_b .. end_b
        let mut try_body = Vec::new();
        structure::decompile_from_stopped(
            cfg, abc, local_count, start_b, end_b, &skip, members, param_count,
            declared, slot_names, &mut try_body,
        )?;

        // handler
        let type_name = if e.type_index == 0 {
            "*".to_string()
        } else {
            abc.pool
                .multiname(e.type_index)
                .and_then(|mn| abc.pool.string(mn.name).map(|s| s.to_string()))
                .unwrap_or_else(|| "*".to_string())
        };
        let mut var_name = if e.name_index == 0 {
            String::new()
        } else {
            // AVM2 spec (abcformat.txt): exception_info.var_name is a
            // multiname index — FFDec ABCException.getVarName resolves it
            // through the multiname pool, not the string pool
            abc.pool
                .multiname(e.name_index)
                .and_then(|mn| abc.pool.string(mn.name).map(|s| s.to_string()))
                .unwrap_or_default()
        };
        if var_name.is_empty()
            || var_name == type_name
            || !var_name
                .chars()
                .next()
                .map(|c| c.is_alphabetic() || c == '_')
                .unwrap_or(false)
        {
            // FFDec reuses the bare name `e` — scopes are per-try
            var_name = "e".to_string();
        }

        let mut hstmts = Vec::new();
        let mut hstack = vec![crate::expr::Expr::Raw("__exception__".into())];
        if structure::decompile_handler(
            cfg, abc, local_count, handler_b, stop_b, &skip, &mut hstack, &mut hstmts,
            members, param_count, declared, slot_names,
        )
        .is_err()
        {
            hstmts = vec![crate::expr::Stmt::Comment(
                "handler body could not be decompiled".into(),
            )];
        }

        out.push(crate::expr::Stmt::Try {
            try_body,
            catches: vec![(var_name, type_name, hstmts)],
        });
        cursor = end_b;
    }

    // linear tail after the last try range
    if cursor < cfg.blocks.len() && !structure::region_done(cfg, cursor, cfg.blocks.len()) {
        let mut tail = Vec::new();
        structure::decompile_from_stopped(
            cfg, abc, local_count, cursor, cfg.blocks.len(), &skip, members,
            param_count, declared, slot_names, &mut tail,
        )?;
        out.extend(tail);
    }
    Ok(out)
}

/// Convenience: decompile by body index.
pub fn decompile_body_ix(abc: &Abc, body_ix: usize) -> Result<String> {
    let body = abc
        .bodies
        .get(body_ix)
        .ok_or_else(|| As3Error::BadCode(format!("no method body {body_ix}")))?;
    decompile_method(abc, body)
}

/// All trait names declared by instance `ix` (instance + static traits),
/// used for FFDec-style `this.Name` references.
pub fn class_member_names(abc: &Abc, ix: usize) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if let Some(inst) = abc.instances.get(ix) {
        for t in &inst.traits {
            if let Some(s) = abc.pool.string(t.name) {
                out.insert(s.to_string());
            }
        }
    }
    if let Some(ci) = abc.classes.get(ix) {
        for t in &ci.traits {
            if let Some(s) = abc.pool.string(t.name) {
                out.insert(s.to_string());
            }
        }
    }
    out
}

/// Rewrites hasnext2 while-loops into  (FFDec). The
/// fold renders the idiom as  with the iterated object assigned to register A right before the
/// loop; that declaration becomes the iterator expression.
fn convert_foreach(stmts: &mut Vec<crate::expr::Stmt>) {
    use crate::expr::{Expr, Stmt};
    let mut i = 0;
    while i < stmts.len() {
        // recurse into nested bodies first
        match &mut stmts[i] {
            Stmt::If { then_body, else_body, .. } => {
                convert_foreach(then_body);
                convert_foreach(else_body);
            }
            Stmt::While { body, .. } => convert_foreach(body),
            Stmt::ForEach { body, .. } => convert_foreach(body),
            Stmt::Try { try_body, catches } => {
                convert_foreach(try_body);
                for (_, _, b) in catches {
                    convert_foreach(b);
                }
            }
            _ => {}
        }
        let (reg_a, reg_b) = match &stmts[i] {
            Stmt::While { cond: Expr::Raw(t), .. } if t.starts_with("hasNext(loc") => {
                let inner = t.trim_start_matches("hasNext(loc");
                let mut parts = inner.split(",");
                let a = parts
                    .next()
                    .and_then(|x| x.trim().parse::<usize>().ok());
                let b = parts
                    .next()
                    .and_then(|x| {
                        x.trim().trim_end_matches(")").trim_start_matches("loc").parse::<usize>().ok()
                    });
                match (a, b) {
                    (Some(a), Some(b)) => (a, b),
                    _ => {
                        i += 1;
                        continue;
                    }
                }
            }
            _ => {
                i += 1;
                continue;
            }
        };

        // body: first  is the loop-variable assignment
        let mut var: Option<Expr> = None;
        let Stmt::While { body, .. } = &mut stmts[i] else {
            unreachable!()
        };
        let mut j = 0;
        while j < body.len() {
            if let Stmt::Expr(Expr::BinOp("=", lhs, value)) = &body[j] {
                let is_index = matches!(&**value,
                    Expr::Index(base, key)
                        if matches!(&**base, Expr::Local(a) if *a == reg_a)
                            && matches!(&**key, Expr::Local(b) if *b == reg_b));
                if is_index {
                    var = Some((**lhs).clone());
                    body.remove(j);
                    break;
                }
            }
            j += 1;
        }
        let Some(var) = var else {
            i += 1;
            continue;
        };

        // iterator: preceding assignment/declaration of register A
        let mut iter: Option<Expr> = None;
        let mut back = i;
        while back > 0 && iter.is_none() {
            back -= 1;
            match &stmts[back] {
                Stmt::LocalDecl { r, init: Some(v), .. } if *r == reg_a => {
                    iter = Some(v.clone());
                }
                Stmt::Expr(Expr::BinOp("=", lhs, v))
                    if matches!(&**lhs, Expr::Local(a) if *a == reg_a) =>
                {
                    iter = Some((**v).clone());
                }
                _ => {}
            }
        }
        let Some(iter) = iter else {
            i += 1;
            continue;
        };

        // drop the iterator-register declaration and splice the ForEach in
        if back < i {
            stmts.remove(back);
            i -= 1;
        }
        // the index register's hoisted declaration is loop-internal too
        let b_decl = stmts
            .iter()
            .position(|s| matches!(s, Stmt::LocalDecl { r, .. } if *r == reg_b));
        if let Some(pos) = b_decl {
            stmts.remove(pos);
            if pos < i {
                i -= 1;
            }
        }
        let Stmt::While { body, .. } = &mut stmts[i] else {
            unreachable!()
        };
        let mut body = std::mem::take(body);
        // remaining `iter[idx]` accesses inside the body use the loop variable
        for st in body.iter_mut() {
            substitute_foreach_access(st, reg_a, reg_b, &var);
        }
        stmts[i] = Stmt::ForEach { var, iter, body };
        i += 1;
    }
}

/// Replaces `locA[locB]` expressions with the for-each variable (FFDec
/// renders loop-body accesses through the named variable).
fn substitute_foreach_access(
    st: &mut crate::expr::Stmt,
    reg_a: usize,
    reg_b: usize,
    var: &crate::expr::Expr,
) {
    use crate::expr::{Expr, Stmt};
    match st {
        Stmt::Expr(e) => substitute_expr(e, reg_a, reg_b, var),
        Stmt::Return(Some(e)) | Stmt::Throw(e) => substitute_expr(e, reg_a, reg_b, var),
        Stmt::LocalDecl { init: Some(e), .. } => substitute_expr(e, reg_a, reg_b, var),
        Stmt::If { cond, then_body, else_body } => {
            substitute_expr(cond, reg_a, reg_b, var);
            for s in then_body.iter_mut() {
                substitute_foreach_access(s, reg_a, reg_b, var);
            }
            for s in else_body.iter_mut() {
                substitute_foreach_access(s, reg_a, reg_b, var);
            }
        }
        Stmt::While { cond, body } | Stmt::ForEach { iter: cond, body, .. } => {
            substitute_expr(cond, reg_a, reg_b, var);
            for s in body.iter_mut() {
                substitute_foreach_access(s, reg_a, reg_b, var);
            }
        }
        Stmt::Switch { cases, default, .. } => {
            for (_, b) in cases {
                for st in b.iter_mut() {
                    substitute_foreach_access(st, reg_a, reg_b, var);
                }
            }
            if let Some(d) = default {
                for st in d.iter_mut() {
                    substitute_foreach_access(st, reg_a, reg_b, var);
                }
            }
        }
        Stmt::Try { try_body, catches } => {
            for s in try_body.iter_mut() {
                substitute_foreach_access(s, reg_a, reg_b, var);
            }
            for (_, _, b) in catches {
                for s in b.iter_mut() {
                    substitute_foreach_access(s, reg_a, reg_b, var);
                }
            }
        }
        _ => {}
    }
}

fn substitute_expr(e: &mut crate::expr::Expr, reg_a: usize, reg_b: usize, var: &crate::expr::Expr) {
    use crate::expr::Expr;
    // bottom-up: substitute children first, then this node
    match e {
        Expr::BinOp(_, a, b)
        | Expr::Index(a, b)
        | Expr::In(a, b)
        | Expr::InstanceOf(a, b) => {
            substitute_expr(a, reg_a, reg_b, var);
            substitute_expr(b, reg_a, reg_b, var);
        }
        Expr::Prop(base, _) | Expr::UnOp(_, base) | Expr::PostOp(_, base) | Expr::TypeOf(base)
        | Expr::Delete(_, base) => substitute_expr(base, reg_a, reg_b, var),
        Expr::Call(f, args) | Expr::NewExpr(f, args) => {
            substitute_expr(f, reg_a, reg_b, var);
            for a in args.iter_mut() {
                substitute_expr(a, reg_a, reg_b, var);
            }
        }
        Expr::Construct(_, args) | Expr::NewArray(args) => {
            for a in args.iter_mut() {
                substitute_expr(a, reg_a, reg_b, var);
            }
        }
        Expr::CallSuper(_, args) => {
            for a in args.iter_mut() {
                substitute_expr(a, reg_a, reg_b, var);
            }
        }
        Expr::Ternary(c, a, b) => {
            substitute_expr(c, reg_a, reg_b, var);
            substitute_expr(a, reg_a, reg_b, var);
            substitute_expr(b, reg_a, reg_b, var);
        }
        Expr::As(a, _) | Expr::Is(a, _) => substitute_expr(a, reg_a, reg_b, var),
        _ => {}
    }
    if let Expr::Index(base, key) = e {
        let hit = matches!(
            (&**base, &**key),
            (Expr::Local(a), Expr::Local(b)) if *a == reg_a && *b == reg_b
        );
        if hit {
            *e = var.clone();
        }
    }
}

/// FFDec ConvertData for activation scopes: the first assignment of each
/// activation slot becomes its declaration (top, in body order) and the
/// assignment leaves the body.
fn fold_activation_inits(
    stmts: &mut Vec<crate::expr::Stmt>,
    slot_types: &std::collections::HashMap<String, String>,
    slot_order: &[String],
    is_initializer: bool,
) {
    use crate::expr::{Expr, Stmt};
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut decls: Vec<crate::expr::Stmt> = Vec::new();
    let mut removed: Vec<usize> = Vec::new();
    for (i, st) in stmts.iter().enumerate() {
        match st {
            Stmt::Expr(Expr::BinOp("=", target, value)) => {
                let Expr::Name(name) = &**target else { break };
                if !slot_types.contains_key(name) || seen.contains(name) {
                    continue;
                }
                seen.insert(name.clone());
                let ty = slot_types.get(name).cloned().unwrap_or_else(|| "*".into());
                // FFDec folds plain values into the declaration; calls and
                // constructions stay as statements (`var height:*;` +
                // `height = ExternalInterface.call(...)`)
                // initializer bodies are strict (calls stay in the body);
                // ordinary methods fold everything (FFDec LocaleSorter)
                let side_effect = is_initializer
                    && matches!(
                        &**value,
                        Expr::Call(..)
                            | Expr::Construct(..)
                            | Expr::NewExpr(..)
                            | Expr::CallSuper(..)
                    );
                decls.push(Stmt::VarDeclNamed {
                    name: name.clone(),
                    ty,
                    init: if side_effect {
                        None
                    } else {
                        Some((**value).clone())
                    },
                });
                if !side_effect {
                    removed.push(i);
                }
            }
            _ => break,
        }
    }
    for i in removed.into_iter().rev() {
        stmts.remove(i);
    }
    if !decls.is_empty() {
        // FFDec lists the declarations in slot order (i, j, k, locale, ...)
        let rank = |n: &String| -> usize {
            slot_order.iter().position(|x| x == n).unwrap_or(usize::MAX)
        };
        decls.sort_by_key(|d| match d {
            Stmt::VarDeclNamed { name, .. } => rank(name),
            _ => usize::MAX,
        });
        decls.extend(stmts.iter().cloned());
        *stmts = decls;
    }
}

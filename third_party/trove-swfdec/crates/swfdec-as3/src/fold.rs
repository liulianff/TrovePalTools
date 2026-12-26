//! Stack folding: turns a linear instruction range into statements +
//! expressions by simulating the AVM2 operand stack. Operates per basic
//! block; the structure phase (structure.rs) stitches blocks together.

use crate::error::{As3Error, Result};
use crate::expr::{Expr, Stmt};
use std::collections::HashMap;
use swfdec_abc::Abc;

thread_local! {
    /// recursion guard for nested function literal decompilation
    static NF_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Folds one basic block's instructions (start..end) into:
/// - statements emitted in order
/// - the stack left on exit (for the structure phase to inspect the branch
///   condition)
pub struct BlockFold<'a> {
    pub abc: &'a Abc,
    /// local register names; index = register (0 = this).
    pub locals: Vec<String>,
    /// class/method context for super calls.
    pub static_receiver: Option<String>,
    /// Trait names declared by the enclosing class (instance + static).
    /// References to these render as `this.Name` (FFDec dialect).
    pub members: std::collections::HashSet<String>,
    /// Method parameter register count: registers 1..=param_count render as
    /// `paramN` (FFDec dialect), later registers as `_locN_`.
    pub param_count: usize,
    /// Registers already declared (`var _locN_:T = v;`) — shared across the
    /// try body and catch handlers so a local is declared exactly once.
    pub declared: std::rc::Rc<std::cell::RefCell<std::collections::HashSet<usize>>>,
    /// Type from the preceding `coerce T` (FFDec localRegTypes).
    pub pending_type: std::cell::RefCell<Option<String>>,
    /// Every class's full name in the ABC (for class-chain recognition).
    pub all_classes: std::collections::HashSet<String>,
    /// Activation-scope slot → variable name (MethodBody traits, FFDec
    /// newactivation handling).
    pub slot_names: HashMap<u32, String>,
}

impl<'a> BlockFold<'a> {
    pub fn new(abc: &'a Abc, local_count: usize) -> Self {
        Self {
            abc,
            locals: (0..local_count).map(|i| format!("_loc{i}_")).collect(),
            static_receiver: None,
            members: std::collections::HashSet::new(),
            param_count: 0,
            declared: std::rc::Rc::new(std::cell::RefCell::new(std::collections::HashSet::new())),
            pending_type: std::cell::RefCell::new(None),
            slot_names: HashMap::new(),
            all_classes: (0..abc.instances.len())
                .filter_map(|ix| {
                    let inst = abc.instances.get(ix)?;
                    let mn = abc.pool.multiname(inst.name)?;
                    let name = abc.pool.string(mn.name)?.to_string();
                    let pkg = if mn.kind == 0x07 {
                        abc.pool
                            .namespace(mn.ns)
                            .and_then(|ns| abc.pool.string(ns.name))
                            .unwrap_or("")
                            .to_string()
                    } else {
                        String::new()
                    };
                    Some(if pkg.is_empty() {
                        name
                    } else {
                        format!("{pkg}.{name}")
                    })
                })
                .collect(),
        }
    }

    /// Register → expression: 0 = this, params = paramN, locals = _locN_.
    fn local_expr(&self, r: usize) -> Expr {
        if r == 0 {
            Expr::Local(0)
        } else if r <= self.param_count {
            Expr::Name(format!("param{r}"))
        } else {
            Expr::Local(r)
        }
    }

    /// A findpropstrict/findproperty/getlex result for a class trait renders
    /// as `this.Name`; globals stay bare/qualified.
    fn resolve_scope_ref(&self, qualified: &str) -> Expr {
        let bare = qualified.rsplit('.').next().unwrap_or(qualified);
        if self.members.contains(bare) {
            Expr::Prop(Box::new(Expr::This), bare.to_string())
        } else if self.slot_names.values().any(|v| v == bare) {
            // closure capture: the enclosing activation's local
            Expr::Name(bare.to_string())
        } else {
            Expr::Name(qualified.to_string())
        }
    }

    /// Scope markers consumed as objects (`@q.prop`, `@q = v`) resolve to
    /// `this.q` for class traits, plain names otherwise.
    fn unwrap_scope_marker(&self, e: Expr) -> Expr {
        match e {
            Expr::Raw(marker) if marker.starts_with('@') => {
                self.resolve_scope_ref(marker.trim_start_matches('@'))
            }
            other => other,
        }
    }

    /// Simple name for a multiname (ignoring the namespace).
    fn simple_name(&self, mn_index: u32) -> String {
        match self.abc.pool.multiname(mn_index) {
            Some(mn) => self.abc.pool.string(mn.name).unwrap_or("").to_string(),
            None => format!("#{}", mn_index),
        }
    }

    /// Qualified name for a QName (package.Class); plain name otherwise.
    /// TypeName (Vector.<T>) renders with the generic parameter list.
    fn qualified_name(&self, mn_index: u32) -> String {
        if let Some(mn) = self.abc.pool.multiname(mn_index) {
            if mn.kind == swfdec_abc::model::mn_kind::TYPENAME {
                let base = self
                    .abc
                    .pool
                    .multiname(mn.qname)
                    .and_then(|q| self.abc.pool.string(q.name))
                    .unwrap_or("Vector")
                    .to_string();
                let base = base.split('$').next().unwrap_or(&base).to_string();
                let params: Vec<String> = mn
                    .params
                    .iter()
                    .map(|p| self.qualified_name(*p))
                    .collect();
                if params.is_empty() {
                    return base;
                }
                return format!("{base}.<{}>", params.join(", "));
            }
        }
        match self.abc.pool.multiname(mn_index) {
            Some(mn) => {
                let name = self.abc.pool.string(mn.name).unwrap_or("").to_string();
                // FFDec qualifies body references only through package
                // namespaces; class-path namespaces (ProtectedNs "pkg:Class",
                // StaticProtectedNs, PrivateNs) render the bare member name
                // and rely on the AS3 scope chain (DependencyParser skips
                // non-package namespaces entirely).
                if mn.kind == 0x07 {
                    if let Some(ns) = self.abc.pool.namespace(mn.ns) {
                        if ns.kind == 0x16 {
                            let pkg = self.abc.pool.string(ns.name).unwrap_or("");
                            if !pkg.is_empty() {
                                return format!("{pkg}.{name}");
                            }
                        }
                    }
                }
                name
            }
            None => format!("#{}", mn_index),
        }
    }

    /// Whether the multiname is a late-bound name (name comes from the
    /// stack): RTQNameL/LA and MultinameL/LA. The pool stores normalized
    /// kinds — plain Multiname (0x09) is NOT late.
    fn is_late(&self, mn_index: u32) -> bool {
        use swfdec_abc::model::mn_kind;
        matches!(
            self.abc.pool.multiname(mn_index).map(|m| m.kind),
            Some(mn_kind::RTQNAMEL)
                | Some(mn_kind::RTQNAMELA)
                | Some(mn_kind::MULTINAMEL)
                | Some(mn_kind::MULTINAMELA)
        )
    }

    /// `obj[key]` with a runtime (late) name: the key sits on top of the
    /// stack, the object beneath it.
    fn fold_late_index(
        &self,
        stack: &mut Vec<Expr>,
        offset: usize,
        synth: &mut usize,
    ) -> (Expr, Expr) {
        let key = pop_stack(stack, offset, synth);
        let obj = pop_stack(stack, offset, synth);
        (obj, key)
    }

    /// Recursively decompiles a nested function literal (FFDec renders
    /// `function(param1:String):void { … }` inline). Closure references to
    /// the enclosing activation resolve through the parent slot names.
    fn render_nested_function(&self, method_info: u32) -> String {
        NF_DEPTH.with(|d| d.set(d.get() + 1));
        let out = self.render_nested_function_inner(method_info);
        NF_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        out
    }

    fn render_nested_function_inner(&self, method_info: u32) -> String {
        if NF_DEPTH.with(|d| d.get()) > 5 {
            return "function():* { /* ... */ }".to_string();
        }
        let Some(mi) = self.abc.methods.get(method_info as usize) else {
            return "function():* { }".to_string();
        };
        // signature: params + optional defaults + return type
        let mut params = Vec::new();
        let opt_from = mi.params.len().saturating_sub(mi.options.len());
        for (i, pt) in mi.params.iter().enumerate() {
            let mut pn = mi
                .param_names
                .get(i)
                .and_then(|ix| self.abc.pool.string(*ix))
                .unwrap_or("")
                .to_string();
            if pn.is_empty() {
                pn = format!("param{}", i + 1);
            }
            let ty = if *pt == 0 {
                "*".to_string()
            } else {
                self.qualified_name(*pt)
            };
            let default = if i >= opt_from {
                mi.options
                    .get(i - opt_from)
                    .and_then(|o| crate::classgen::literal_from_kind(self.abc, o.kind, o.value))
                    .map(|v| format!(" = {v}"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            params.push(format!("{pn}:{ty}{default}"));
        }
        let ret = if mi.return_type == 0 {
            "*".to_string()
        } else {
            self.qualified_name(mi.return_type)
        };

        // body
        let Some(bix) = self.abc.bodies.iter().position(|b| b.method == method_info) else {
            return format!("function({}) : {ret} {{ }}", params.join(", "));
        };
        let body = &self.abc.bodies[bix];
        // closure slots: parent activation names + the nested body's own
        let mut slots = self.slot_names.clone();
        for t in &body.traits {
            if let swfdec_abc::model::TraitData::Slot { slot_id, .. } = &t.data {
                if let Some(m) = self.abc.pool.multiname(t.name) {
                    if let Some(name) = self.abc.pool.string(m.name) {
                        slots.insert(*slot_id, name.to_string());
                    }
                }
            }
        }
        let exc: Vec<(u32, u32, u32)> = body
            .exceptions
            .iter()
            .map(|e| (e.start, e.end, e.target))
            .collect();
        let Ok(cfg) = crate::cfg::Cfg::build(&body.code, &exc, &[]) else {
            return format!("function({}) : {ret} {{ /* cfg failed */ }}", params.join(", "));
        };
        let declared: std::rc::Rc<std::cell::RefCell<std::collections::HashSet<usize>>> =
            std::rc::Rc::new(std::cell::RefCell::new(std::collections::HashSet::new()));
        let members = self.members.clone();
        let Ok(b) = crate::structure::decompile(
            &cfg,
            self.abc,
            body.local_count as usize,
            &members,
            mi.params.len(),
            &declared,
            &slots,
            None, // a nested function has its own receiver
        ) else {
            return format!("function({}) : {ret} {{ /* decompile failed */ }}", params.join(", "));
        };
        // strip the implicit trailing return; destructure for render
        let mut stmts = b.stmts;
        while let Some(last) = stmts.last() {
            match last {
                Stmt::Return(None) | Stmt::Comment(_) => {
                    stmts.pop();
                }
                _ => break,
            }
        }
        let mut out = String::new();
        crate::expr::render_stmts(&mut out, &stmts, 1);
        // function *literals* render without the ` : Ret` method spacing
        format!(
            "function({}):{ret}\n{{\n{out}}}",
            params.join(", ")
        )
    }

    /// Assignment to a local register; the first one emits the FFDec-style
    /// declaration `var _locN_:T = v;` (type from a preceding coerce).
    /// Parameters (`paramN`) and `this` are never declared.
    fn emit_local_assign(&self, stmts: &mut Vec<Stmt>, r: usize, v: Expr) {
        // binding the activation object to its register is bookkeeping
        if matches!(v, Expr::Raw(ref m) if m == "__activation__") {
            return;
        }
        if r == 0 || r <= self.param_count {
            let target = Expr::Name(format!("param{r}"));
            stmts.push(Stmt::Expr(Expr::BinOp("=", Box::new(target), Box::new(v))));
            return;
        }
        let first = !self.declared.borrow().contains(&r);
        if first {
            self.declared.borrow_mut().insert(r);
            let ty = self
                .pending_type
                .borrow_mut()
                .take()
                .unwrap_or_else(|| infer_local_type(&v));
            stmts.push(Stmt::LocalDecl {
                r,
                ty,
                init: Some(v),
            });
        } else {
            let target = Expr::Local(r);
            stmts.push(Stmt::Expr(Expr::BinOp("=", Box::new(target), Box::new(v))));
        }
    }

    /// Folds insns[start..end]. `stack` may carry values in; returns it.
    pub fn fold(
        &self,
        insns: &[crate::insn::Insn],
        start: usize,
        end: usize,
        stack: &mut Vec<Expr>,
        stmts: &mut Vec<Stmt>,
    ) -> Result<()> {
        let mut synth = 0usize;
        for (ii, ins) in insns[start..end].iter().enumerate() {
            let n = ins.name;
            match n {
                // ---- constants ----
                // pushbyte/pushshort operands are SIGNED (AVM2 spec): 0xFF → -1.
                "pushbyte" => stack.push(Expr::Int(ins.values[0] as u8 as i8 as i32)),
                "pushshort" => stack.push(Expr::Int(ins.values[0] as u16 as i16 as i32)),
                "pushint" => {
                    let v = self.abc.pool.int(ins.values[0] as u32).unwrap_or(0);
                    stack.push(Expr::Int(v));
                }
                "pushuint" => {
                    let v = self.abc.pool.uint(ins.values[0] as u32).unwrap_or(0);
                    stack.push(Expr::UInt(v));
                }
                "pushdouble" => {
                    let v = self.abc.pool.double(ins.values[0] as u32).unwrap_or(f64::NAN);
                    stack.push(Expr::Double(crate::expr_fmt::fmt_f64(v)));
                }
                "pushstring" => {
                    let s = self
                        .abc
                        .pool
                        .string(ins.values[0] as u32)
                        .unwrap_or("")
                        .to_string();
                    stack.push(Expr::Str(s));
                }
                "pushtrue" => stack.push(Expr::True),
                "pushfalse" => stack.push(Expr::False),
                "pushnull" => stack.push(Expr::Null),
                "pushundefined" => stack.push(Expr::Undefined),
                "pushnan" => stack.push(Expr::Double("NaN".into())),
                "pushnamespace" => stack.push(Expr::Raw("namespace".into())),
                "getlocal" => {
                    let r = ins.values[0] as usize;
                    stack.push(self.local_expr(r));
                }
                "getlocal0" | "getlocal1" | "getlocal2" | "getlocal3" => {
                    let r = n.trim_start_matches("getlocal").parse::<usize>().unwrap_or(0);
                    stack.push(self.local_expr(r));
                }
                "setlocal" => {
                    let r = ins.values[0] as usize;
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    self.emit_local_assign(stmts, r, v);
                }
                "setlocal0" | "setlocal1" | "setlocal2" | "setlocal3" => {
                    let r = n.trim_start_matches("setlocal").parse::<usize>().unwrap_or(0);
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    self.emit_local_assign(stmts, r, v);
                }
                "kill" => {} // register death: declarations are emitted up front

                // ---- XML / function application ----
                "applytype" => {
                    let count = ins.values.first().copied().unwrap_or(0) as usize;
                    while stack.len() < count + 1 {
                        synth += 1;
                        stack.insert(0, Expr::Raw(format!("__stack{synth}__")));
                    }
                    // 栈序:args 在顶,function 在其下
                    let mut args = Vec::with_capacity(count);
                    for _ in 0..count {
                        args.push(stack.pop().unwrap());
                    }
                    let func = stack.pop().unwrap();
                    args.reverse();
                    let mut call = String::new();
                    func.render(&mut call, 11);
                    call.push('(');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            call.push_str(", ");
                        }
                        a.render(&mut call, 0);
                    }
                    call.push(')');
                    stack.push(Expr::Raw(call));
                }
                "esc_xelem" | "esc_xattr" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    let mut call = String::from("escapeXML(");
                    v.render(&mut call, 0);
                    call.push(')');
                    stack.push(Expr::Raw(call));
                }
                "getdescendants" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    let mut call = String::from("descendants(");
                    v.render(&mut call, 0);
                    call.push(')');
                    stack.push(Expr::Raw(call));
                }
                "checkfilter" => {
                    // 校验栈顶 XML 节点:值不变
                }

                // ---- scope ----
                "newcatch" => {
                    let idx = ins.values.first().copied().unwrap_or(0);
                    stack.push(Expr::Raw(format!("__catch{idx}__")));
                }
                "newactivation" => stack.push(Expr::Raw("__activation__".into())),
                "getscopeobject" => stack.push(Expr::Raw("__activation__".into())),
                "pushscope" | "popscope" | "pushwith" | "label" | "nop"
                | "debug" | "debugfile" | "debugline" | "bkpt" | "bkptline" | "prologue"
                | "sweep" | "mark" | "timestamp" | "codegenop" | "verifyop" | "verifypass"
                | "alloc" => {}

                // ---- scope access ----
                "getscopeobject" => stack.push(Expr::Raw("scope".into())),
                "getglobalscope" => stack.push(Expr::Global),
                "getouterscope" => stack.push(Expr::Raw("outerScope".into())),
                "getglobalslot" => {
                    let idx = ins.values[0] as u32;
                    stack.push(Expr::Index(
                        Box::new(Expr::Global),
                        Box::new(Expr::Int(idx as i32)),
                    ));
                }
                "setglobalslot" => {
                    let idx = ins.values[0] as u32;
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stmts.push(Stmt::Expr(Expr::BinOp(
                        "=",
                        Box::new(Expr::Index(
                            Box::new(Expr::Global),
                            Box::new(Expr::Int(idx as i32)),
                        )),
                        Box::new(v),
                    )));
                }

                // ---- object / property ----
                "findpropstrict" => {
                    let q = self.qualified_name(ins.values[0] as u32);
                    stack.push(Expr::Raw(format!("@{q}"))); // scope marker
                }
                "findproperty" => {
                    let q = self.qualified_name(ins.values[0] as u32);
                    stack.push(Expr::Raw(format!("@{q}")));
                }
                "finddef" => {
                    let q = self.qualified_name(ins.values[0] as u32);
                    stack.push(Expr::Raw(format!("@{q}")));
                }
                "getlex" => {
                    let q = self.qualified_name(ins.values[0] as u32);
                    stack.push(self.resolve_scope_ref(&q));
                }
                "getproperty" => {
                    let mn = ins.values[0] as u32;
                    if self.is_late(mn) {
                        let (obj, key) = self.fold_late_index(stack, ins.offset, &mut synth);
                        let obj = self.unwrap_scope_marker(obj);
                        stack.push(Expr::Index(Box::new(obj), Box::new(key)));
                    } else {
                        let obj = pop_stack(stack, ins.offset, &mut synth);
                        // findpropstrict/findproperty X + getproperty X: FFDec
                        // drops the scope object; the member resolves through
                        // the scope chain (this.x for own traits, bare x for
                        // inherited/script-scope traits).
                        let scope_member = if let Expr::Raw(marker) = &obj {
                            marker.strip_prefix('@').map(|q| self.resolve_scope_ref(q))
                        } else {
                            None
                        };
                        if let Some(acc) = scope_member {
                            stack.push(acc);
                        } else {
                            let obj = self.unwrap_scope_marker(obj);
                            let name = self.simple_name(mn);
                            stack.push(Expr::Prop(Box::new(obj), name));
                        }
                    }
                }
                "setproperty" => {
                    let mn = ins.values[0] as u32;
                    let value = pop_stack(stack, ins.offset, &mut synth);
                    let target = if self.is_late(mn) {
                        let (obj, key) = self.fold_late_index(stack, ins.offset, &mut synth);
                        let obj = self.unwrap_scope_marker(obj);
                        Expr::Index(Box::new(obj), Box::new(key))
                    } else {
                        let obj = pop_stack(stack, ins.offset, &mut synth);
                        let scope_member = if let Expr::Raw(marker) = &obj {
                            marker.strip_prefix('@').map(|q| self.resolve_scope_ref(q))
                        } else {
                            None
                        };
                        match scope_member {
                            Some(t) => t,
                            None => {
                                let obj = self.unwrap_scope_marker(obj);
                                Expr::Prop(Box::new(obj), self.simple_name(mn))
                            }
                        }
                    };
                    stmts.push(Stmt::Expr(Expr::BinOp("=", Box::new(target), Box::new(value))));
                }
                "initproperty" => {
                    let mn = ins.values[0] as u32;
                    let value = pop_stack(stack, ins.offset, &mut synth);
                    let target = if self.is_late(mn) {
                        let (obj, key) = self.fold_late_index(stack, ins.offset, &mut synth);
                        let obj = self.unwrap_scope_marker(obj);
                        Expr::Index(Box::new(obj), Box::new(key))
                    } else {
                        let obj = pop_stack(stack, ins.offset, &mut synth);
                        let scope_member = if let Expr::Raw(marker) = &obj {
                            marker.strip_prefix('@').map(|q| self.resolve_scope_ref(q))
                        } else {
                            None
                        };
                        match scope_member {
                            Some(t) => t,
                            None => {
                                let obj = self.unwrap_scope_marker(obj);
                                Expr::Prop(Box::new(obj), self.simple_name(mn))
                            }
                        }
                    };
                    stmts.push(Stmt::Expr(Expr::BinOp("=", Box::new(target), Box::new(value))));
                }
                "deleteproperty" => {
                    let mn = ins.values[0] as u32;
                    if self.is_late(mn) {
                        // delete obj[key]: key on top, object beneath
                        let key = pop_stack(stack, ins.offset, &mut synth);
                        let obj = pop_stack(stack, ins.offset, &mut synth);
                        let obj = self.unwrap_scope_marker(obj);
                        stack.push(Expr::Delete(
                            String::new(),
                            Box::new(Expr::Index(Box::new(obj), Box::new(key))),
                        ));
                    } else {
                        let obj = pop_stack(stack, ins.offset, &mut synth);
                        let scope_member = if let Expr::Raw(marker) = &obj {
                            marker.strip_prefix('@').map(|q| self.resolve_scope_ref(q))
                        } else {
                            None
                        };
                        let del = match scope_member {
                            // findproperty X; deleteproperty X → delete on the
                            // scope-resolved member
                            Some(Expr::Prop(base, member)) => Expr::Delete(member, base),
                            Some(other) => Expr::Delete(String::new(), Box::new(other)),
                            None => {
                                let obj = self.unwrap_scope_marker(obj);
                                Expr::Delete(self.simple_name(mn), Box::new(obj))
                            }
                        };
                        stack.push(del);
                    }
                }
                "getslot" => {
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    let idx = ins.values[0] as u32;
                    // activation-scope slots read as their declared variables
                    if matches!(obj, Expr::Raw(ref m) if m == "__activation__") {
                        let name = self
                            .slot_names
                            .get(&idx)
                            .cloned()
                            .unwrap_or_else(|| format!("slot{idx}"));
                        stack.push(Expr::Name(name));
                    } else {
                        stack.push(Expr::Index(Box::new(obj), Box::new(Expr::Int(idx as i32))));
                    }
                }
                "setslot" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    let idx = ins.values[0] as u32;
                    let target = if matches!(obj, Expr::Raw(ref m) if m == "__activation__") {
                        let name = self
                            .slot_names
                            .get(&idx)
                            .cloned()
                            .unwrap_or_else(|| format!("slot{idx}"));
                        Expr::Name(name)
                    } else {
                        Expr::Index(Box::new(obj), Box::new(Expr::Int(idx as i32)))
                    };
                    stmts.push(Stmt::Expr(Expr::BinOp("=", Box::new(target), Box::new(v))));
                }

                // ---- calls ----
                "callproperty" | "callpropvoid" => {
                    let mn = ins.values[0] as u32;
                    let argc = ins.values[1] as usize;
                    let args = pop_args(stack, argc, ins.offset)?;
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    let name = self.simple_name(mn);
                    let call = match obj {
                        Expr::Raw(marker) if marker.starts_with('@') => {
                            // findpropstrict → this-prefixed class trait call or
                            // static/global call
                            let q = marker.trim_start_matches('@').to_string();
                            Expr::Call(Box::new(self.resolve_scope_ref(&q)), args)
                        }
                        base => Expr::Call(Box::new(Expr::Prop(Box::new(base), name)), args),
                    };
                    if n == "callproperty" {
                        stack.push(call);
                    } else {
                        stmts.push(Stmt::Expr(call));
                    }
                }
                "callsuper" | "callsupervoid" | "callsuperid" => {
                    let mn = ins.values[0] as u32;
                    let argc = ins.values[1] as usize;
                    let args = pop_args(stack, argc, ins.offset)?;
                    let name = self.simple_name(mn);
                    let call = Expr::CallSuper(name, args);
                    if n == "callsuper" {
                        stack.push(call);
                    } else {
                        stmts.push(Stmt::Expr(call));
                    }
                }
                "callproplex" => {
                    let mn = ins.values[0] as u32;
                    let argc = ins.values[1] as usize;
                    let args = pop_args(stack, argc, ins.offset)?;
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    let name = self.simple_name(mn);
                    stack.push(Expr::Call(
                        Box::new(Expr::Prop(Box::new(obj), name)),
                        args,
                    ));
                }
                "callmethod" => {
                    let argc = ins.values[1] as usize;
                    let func = pop_stack(stack, ins.offset, &mut synth);
                    let args = pop_args(stack, argc, ins.offset)?;
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::Call(
                        Box::new(Expr::Prop(Box::new(obj), format!("{}", func.to_source()))),
                        args,
                    ));
                }
                "call" => {
                    let argc = ins.values[0] as usize;
                    let func = pop_stack(stack, ins.offset, &mut synth);
                    let args = pop_args(stack, argc, ins.offset)?;
                    stack.push(Expr::Call(Box::new(func), args));
                }
                "construct" => {
                    let argc = ins.values[0] as usize;
                    let args = pop_args(stack, argc, ins.offset)?;
                    let ctor = pop_stack(stack, ins.offset, &mut synth);
                    let ctor = match (&self.static_receiver, ctor) {
                        (Some(owner), Expr::Local(0)) => Expr::Name(owner.clone()),
                        (_, ctor) => ctor,
                    };
                    stack.push(Expr::NewExpr(Box::new(ctor), args));
                }
                "constructprop" => {
                    let mn = ins.values[0] as u32;
                    let argc = ins.values[1] as usize;
                    let args = pop_args(stack, argc, ins.offset)?;
                    // constructprop consumes the findpropstrict scope object
                    // pushed beneath the arguments.
                    let _scope = pop_stack(stack, ins.offset, &mut synth);
                    let q = self.qualified_name(mn);
                    stack.push(Expr::Construct(q, args));
                }
                "constructsuper" => {
                    let argc = ins.values[0] as usize;
                    let args = pop_args(stack, argc, ins.offset)?;
                    stmts.push(Stmt::Expr(Expr::CallSuper(String::new(), args)));
                }
                "newfunction" => {
                    let mi = ins.values[0] as u32;
                    let src = self.render_nested_function(mi);
                    stack.push(Expr::Raw(src));
                }
                "newclass" => {
                    stack.push(Expr::Raw(format!(
                        "new class#{}",
                        ins.values[0]
                    )));
                }
                "newobject" => {
                    let n = ins.values[0] as usize;
                    let mut props = Vec::with_capacity(n);
                    for _ in 0..n {
                        let v = pop_stack(stack, ins.offset, &mut synth);
                        let k = pop_stack(stack, ins.offset, &mut synth);
                        let key = match k {
                            Expr::Str(s) => s,
                            other => other.to_source(),
                        };
                        props.push((key, v));
                    }
                    props.reverse();
                    stack.push(Expr::NewObject(props));
                }
                "newarray" => {
                    let n = ins.values[0] as usize;
                    let items = pop_args(stack, n, ins.offset)?;
                    stack.push(Expr::NewArray(items));
                }

                // ---- stack manipulation ----
                "dup" => {
                    // `dup; setlocal r` idiom: the stack copy becomes a read
                    // of the local (FFDec localRegs — renders `_loc9_.getHours()`
                    // instead of re-printing the producer expression)
                    let next_reg = insns
                        .get(start + ii + 1)
                        .filter(|nx| nx.name == "setlocal" || nx.name.starts_with("setlocal"))
                        .and_then(|nx| {
                            let rn = nx.name.trim_start_matches("setlocal");
                            if rn.is_empty() {
                                None
                            } else {
                                rn.parse::<usize>().ok()
                            }
                        })
                        .or_else(|| {
                            let nx = insns.get(start + ii + 1)?;
                            if nx.name == "setlocal" {
                                nx.values.first().map(|v| *v as usize)
                            } else {
                                None
                            }
                        });
                    if let Some(r) = next_reg {
                        if let Some(top) = stack.pop() {
                            stack.push(self.local_expr(r));
                            stack.push(top);
                            continue;
                        }
                    }
                    if let Some(top) = stack.last().cloned() {
                        stack.push(top);
                    } else {
                        synth += 1;
                        stack.push(Expr::Raw(format!("__stack{synth}__")));
                    }
                }
                "pop" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    if is_side_effect(&v) {
                        stmts.push(Stmt::Expr(v));
                    }
                }
                "swap" => {
                    while stack.len() < 2 {
                        synth += 1;
                        stack.insert(0, Expr::Raw(format!("__stack{synth}__")));
                    }
                    let len = stack.len();
                    stack.swap(len - 1, len - 2);
                }

                // ---- arithmetic / logic ----
                "add" | "add_i" | "concat" => {
                    let b = pop_stack(stack, ins.offset, &mut synth);
                    let a = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::BinOp("+", Box::new(a), Box::new(b)));
                }
                "subtract" | "subtract_i" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("-", b));
                }
                "multiply" | "multiply_i" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("*", b));
                }
                "divide" | "divide_p" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("/", b));
                }
                "modulo" | "modulo_p" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("%", b));
                }
                "bitand" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("&", b));
                }
                "bitor" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("|", b));
                }
                "bitxor" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("^", b));
                }
                "lshift" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("<<", b));
                }
                "rshift" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop(">>", b));
                }
                "urshift" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop(">>>", b));
                }
                "equals" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("==", b));
                }
                "strictequals" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("===", b));
                }
                "lessthan" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("<", b));
                }
                "lessequals" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop("<=", b));
                }
                "greaterthan" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop(">", b));
                }
                "greaterequals" => {
                    let b = pop2(stack, ins.offset)?;
                    stack.push(binop(">=", b));
                }
                "in" => {
                    let o = pop_stack(stack, ins.offset, &mut synth);
                    let k = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::In(Box::new(k), Box::new(o)));
                }
                "instanceof" => {
                    let o = pop_stack(stack, ins.offset, &mut synth);
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::InstanceOf(Box::new(v), Box::new(o)));
                }
                "istype" => {
                    let t = self.qualified_name(ins.values[0] as u32);
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::Is(Box::new(v), t));
                }
                "istypelate" => {
                    // FFDec renders the runtime type check as `is` too
                    let t = pop_stack(stack, ins.offset, &mut synth);
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::Is(Box::new(v), t.to_source()));
                }
                "not" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::UnOp("!", Box::new(v)));
                }
                "negate" | "negate_i" | "negate_p" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::UnOp("-", Box::new(v)));
                }
                "bitnot" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::UnOp("~", Box::new(v)));
                }
                "increment" | "increment_i" | "increment_p" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    // only local registers take ++v; property reads are
                    // arithmetic (mutating a property would be wrong)
                    if matches!(v, Expr::Local(_)) {
                        stack.push(Expr::UnOp("++", Box::new(v)));
                    } else {
                        stack.push(Expr::BinOp("+", Box::new(v), Box::new(Expr::Int(1))));
                    }
                }
                "decrement" | "decrement_i" | "decrement_p" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    if matches!(v, Expr::Local(_)) {
                        stack.push(Expr::UnOp("--", Box::new(v)));
                    } else {
                        stack.push(Expr::BinOp("-", Box::new(v), Box::new(Expr::Int(1))));
                    }
                }
                "inclocal" | "inclocal_i" | "inclocal_p" => {
                    let r = ins.values[0] as usize;
                    stmts.push(Stmt::Expr(Expr::PostOp("++", Box::new(Expr::Local(r)))));
                }
                "declocal" | "declocal_i" | "declocal_p" => {
                    let r = ins.values[0] as usize;
                    stmts.push(Stmt::Expr(Expr::PostOp("--", Box::new(Expr::Local(r)))));
                }
                "typeof" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::TypeOf(Box::new(v)));
                }
                "astype" => {
                    let t = self.qualified_name(ins.values[0] as u32);
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::As(Box::new(v), t));
                }
                "astypelate" => {
                    let t = pop_stack(stack, ins.offset, &mut synth);
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::As(Box::new(v), t.to_source()));
                }
                "coerce" => {
                    // identity at source level, but a typed coerce names the
                    // local's declaration type (FFDec localRegTypes).
                    let t = self.qualified_name(ins.values[0] as u32);
                    *self.pending_type.borrow_mut() = Some(t);
                }
                // real conversions (explicit in source) render int()/uint();
                // plain coerces fold into the next local's declared type
                // (FFDec localRegTypes)
                "convert_i" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    // feeding a fresh local: fold into its declared type
                    let nxt = insns.get(start + ii + 1).map(|x| x.name);
                    if nxt == Some("setlocal") || nxt.map(|x| x.starts_with("setlocal")).unwrap_or(false) {
                        stack.push(v);
                        *self.pending_type.borrow_mut() = Some("int".to_string());
                    } else {
                        stack.push(Expr::Raw(format!("int({})", v.to_source())));
                    }
                }
                "convert_u" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    let nxt = insns.get(start + ii + 1).map(|x| x.name);
                    if nxt == Some("setlocal") || nxt.map(|x| x.starts_with("setlocal")).unwrap_or(false) {
                        stack.push(v);
                        *self.pending_type.borrow_mut() = Some("uint".to_string());
                    } else {
                        stack.push(Expr::Raw(format!("uint({})", v.to_source())));
                    }
                }
                "coerce_i" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(v);
                    *self.pending_type.borrow_mut() = Some("int".to_string());
                }
                "coerce_u" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(v);
                    *self.pending_type.borrow_mut() = Some("uint".to_string());
                }
                "coerce_s" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(v);
                    *self.pending_type.borrow_mut() = Some("String".to_string());
                }
                "coerce_a" | "coerce_b" | "coerce_d" | "coerce_o"
                | "convert_b" | "convert_d"
                | "convert_o" | "convert_f" | "convert_f4" => {
                    // identity at source level; the declaration/type carries
                    // the coercion. `_p`/`_i`/`_d` arithmetic variants keep
                    // semantics.
                }

                // ---- control transfer (structure phase consumes these) ----
                "returnvoid" => stmts.push(Stmt::Return(None)),
                "returnvalue" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stmts.push(Stmt::Return(Some(v)));
                }
                "throw" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    stmts.push(Stmt::Throw(v));
                }
                "jump" | "lookupswitch" => {}

                // ---- iteration helpers (raw) ----
                "hasnext" => {
                    pop_stack(stack, ins.offset, &mut synth);
                    pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::Raw("hasNext".into()));
                }
                "hasnext2" => {
                    stack.push(Expr::Raw(format!(
                        "hasNext(loc{}, loc{})",
                        ins.values[0], ins.values[1]
                    )));
                }
                "nextname" => {
                    let idx = pop_stack(stack, ins.offset, &mut synth);
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::Index(
                        Box::new(obj),
                        Box::new(Expr::BinOp("+", Box::new(idx), Box::new(Expr::Str(String::new())))),
                    ));
                }
                "nextvalue" => {
                    let idx = pop_stack(stack, ins.offset, &mut synth);
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    stack.push(Expr::Index(Box::new(obj), Box::new(idx)));
                }

                // ---- misc ----
                "getsuper" => {
                    let mn = ins.values[0] as u32;
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    let name = self.simple_name(mn);
                    // `this` receiver renders plain `super.x` (FFDec)
                    let base = match obj {
                        Expr::This | Expr::Local(0) => Expr::Raw("super".into()),
                        other => other,
                    };
                    stack.push(Expr::Prop(Box::new(base), name));
                }
                "setsuper" => {
                    let v = pop_stack(stack, ins.offset, &mut synth);
                    let obj = pop_stack(stack, ins.offset, &mut synth);
                    let mn = ins.values[0] as u32;
                    let name = self.simple_name(mn);
                    let base = match obj {
                        Expr::This | Expr::Local(0) => Expr::Raw("super".into()),
                        other => other,
                    };
                    stmts.push(Stmt::Expr(Expr::BinOp(
                        "=",
                        Box::new(Expr::Prop(Box::new(base), name)),
                        Box::new(v),
                    )));
                }
                "checkfilter" | "deldescendants" | "getdescendants" | "esc_xattr"
                | "esc_xelem" | "dxns" | "dxnslate" | "decode" | "doubletoatom" | "unplus"
                | "int" | "uint" | "double" | "decimal" | "pushdecimal" | "pushfloat"
                | "pushfloat4" | "pushdnan" | "lf32" | "lf64" | "lf32x4" | "li8" | "li16"
                | "li32" | "sf32" | "sf64" | "sf32x4" | "si8" | "si16" | "si32" | "sxi1"
                | "sxi8" | "sxi16" | "sxi32" | "abs_jump" | "invalid"
                | "setpropertylate" => {
                    return Err(As3Error::Unsupported(format!("opcode {n} at {}", ins.offset)));
                }
                other => {
                    return Err(As3Error::Unsupported(format!("opcode {other} at {}", ins.offset)));
                }
            }
        }
        Ok(())
    }
}

fn binop(op: &'static str, pair: (Expr, Expr)) -> Expr {
    Expr::BinOp(op, Box::new(pair.0), Box::new(pair.1))
}

fn pop2(stack: &mut Vec<Expr>, offset: usize) -> Result<(Expr, Expr)> {
    let b = stack.pop().ok_or_else(|| stack_underflow(offset))?;
    let a = stack.pop().ok_or_else(|| stack_underflow(offset))?;
    Ok((a, b))
}

fn pop_args(stack: &mut Vec<Expr>, n: usize, offset: usize) -> Result<Vec<Expr>> {
    if stack.len() < n {
        return Err(stack_underflow(offset));
    }
    let args: Vec<Expr> = stack.split_off(stack.len() - n);
    Ok(args)
}

#[allow(dead_code)]
fn stack_underflow(offset: usize) -> As3Error {
    As3Error::BadCode(format!("stack underflow at offset {offset}"))
}

/// 栈下流时合成占位表达式而不是报错——FFDec 同样容忍异常区/switch 臂
/// 的栈高度不连续,输出 `__stackN__` 占位保持可读性。
fn pop_stack(stack: &mut Vec<Expr>, _offset: usize, synth: &mut usize) -> Expr {
    stack.pop().unwrap_or_else(|| {
        *synth += 1;
        Expr::Raw(format!("__stack{synth}__"))
    })
}

/// FFDec local type inference from the initializing value when no coerce
/// names the type.
fn infer_local_type(v: &Expr) -> String {
    match v {
        Expr::Int(_) => "int".to_string(),
        Expr::UInt(_) => "uint".to_string(),
        Expr::Double(_) => "Number".to_string(),
        Expr::Str(_) => "String".to_string(),
        Expr::True | Expr::False => "Boolean".to_string(),
        Expr::BinOp("+", l, r)
            if matches!(&**l, Expr::Str(_))
                || matches!(&**r, Expr::Str(_)) =>
        {
            "String".to_string()
        }
        _ => "*".to_string(),
    }
}

fn is_assignable(e: &Expr) -> bool {
    matches!(e, Expr::Local(_) | Expr::Prop(..) | Expr::Index(..))
}

fn is_side_effect(e: &Expr) -> bool {
    match e {
        Expr::Call(..)
        | Expr::CallSuper(..)
        | Expr::Construct(..)
        | Expr::NewExpr(..)
        | Expr::Delete(..) => true,
        Expr::BinOp(op, ..) => *op == "=",
        _ => false,
    }
}

//! Port of `graph.TranslateStack`: the expression stack whose values flow
//! into the statement output through `PushItem`s (and can be pulled back via
//! `pop()` when a later instruction needs them).
//!
//! `outputQueue` / `connectedOutput` mirror the Java fields; `outputQueue`
//! buffers items until the next stack pop finishes the block into the
//! connected output list.

use std::cell::RefCell;
use std::rc::Rc;

use super::equal::LinkedIdSet;
use super::item::{self, It, K};

/// Per-stack marks (`TranslateStack.setMark/getMark`) — keyed by name.
pub type Marks = Rc<RefCell<std::collections::HashMap<String, It>>>;

/// The shared tail of a `List<GraphTargetItem> output` that instructions
/// append statements into. FFDec passes the raw list around; we wrap it in a
/// RefCell so one `Stack` can hold a pointer to it.
pub type Output = Rc<RefCell<Vec<It>>>;

pub struct Stack {
    items: Vec<It>,
    output_queue: Vec<It>,
    connected_output: Option<Output>,
    preceding_output: Option<Output>,
    preceding_output_start: usize,
    prev_output_size: usize,
    pub marks: Marks,
    pub empty_pop_count: usize,
    pub do_no_push_items_to_output: bool,
    /// Synthetic `PopItem` identity for out-of-bounds pops (Java lazily makes
    /// one `PopItem` per stack).
    underflow_pop: Option<It>,
    /// `localData.maxTempIndex` — shared mutable counter.
    pub max_temp: Rc<RefCell<i32>>,
}

impl Stack {
    pub fn new(max_temp: Rc<RefCell<i32>>) -> Stack {
        Stack {
            items: Vec::new(),
            output_queue: Vec::new(),
            connected_output: None,
            preceding_output: None,
            preceding_output_start: 0,
            prev_output_size: 0,
            marks: Rc::new(RefCell::new(std::collections::HashMap::new())),
            empty_pop_count: 0,
            do_no_push_items_to_output: false,
            underflow_pop: None,
            max_temp,
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `clone()`: the queue is copied, the connected output stays shared.
    pub fn clone_stack(&self) -> Stack {
        Stack {
            items: self.items.clone(),
            output_queue: self.output_queue.clone(),
            connected_output: self.connected_output.clone(),
            preceding_output: self.preceding_output.clone(),
            preceding_output_start: self.preceding_output_start,
            prev_output_size: self.prev_output_size,
            marks: self.marks.clone(),
            empty_pop_count: self.empty_pop_count,
            do_no_push_items_to_output: self.do_no_push_items_to_output,
            underflow_pop: None,
            max_temp: self.max_temp.clone(),
        }
    }

    /// `clear()`.
    pub fn clear(&mut self) {
        self.items.clear();
        self.output_queue.clear();
    }

    /// `setConnectedOutput(prevOutputSize, output, localData)`.
    pub fn set_connected_output(&mut self, prev_output_size: usize, output: Output) {
        self.prev_output_size = prev_output_size;
        self.connected_output = Some(output);
    }

    /// `setPrecedingOutput`: allow a pop to recover a saved PushItem from the
    /// merged graph output when the current part output has no stack value.
    pub fn set_preceding_output(&mut self, output: Option<Output>, start: usize) {
        self.preceding_output = output;
        self.preceding_output_start = start;
    }

    pub fn preceding_output(&self) -> Option<Output> {
        self.preceding_output.clone()
    }

    pub fn references_temporary(&self, temp: i32) -> bool {
        let mut pending = self.items.clone();
        let mut seen = std::collections::HashSet::new();
        while let Some(item) = pending.pop() {
            if !seen.insert(Rc::as_ptr(&item) as usize) {
                continue;
            }
            if !matches!(item.borrow().k, K::SetTemporary { .. })
                && item::temp_index(&item) == Some(temp)
            {
                return true;
            }
            pending.extend(super::behav::sub_items(&item));
        }
        false
    }

    pub fn set_mark(&self, name: &str, value: It) {
        self.marks.borrow_mut().insert(name.to_string(), value);
    }

    pub fn get_mark(&self, name: &str) -> Option<It> {
        self.marks.borrow().get(name).cloned()
    }

    /// `push(item)`.
    pub fn push(&mut self, item: It) {
        if !self.output_queue.is_empty() {
            let out = self.connected_output.clone();
            if let Some(out) = out {
                self.finish_block(&out, false);
            }
        }
        self.items.push(item);
    }

    /// `get(index)` (0-based from the bottom); out of bounds → the synthetic
    /// PopItem.
    pub fn get(&mut self, index: usize) -> It {
        match self.items.get(index) {
            Some(v) => v.clone(),
            None => self.underflow_pop_item(),
        }
    }

    /// `peek()` — top.
    pub fn peek(&mut self) -> It {
        match self.items.last() {
            Some(v) => v.clone(),
            None => self.underflow_pop_item(),
        }
    }

    /// `peek(index)` — `get(size() - index)` in Java (1 = top).
    pub fn peek_n(&mut self, index: usize) -> It {
        if index > self.items.len() {
            return self.underflow_pop_item();
        }
        let i = self.items.len() - index;
        self.items[i].clone()
    }

    fn underflow_pop_item(&mut self) -> It {
        if let Some(p) = &self.underflow_pop {
            return p.clone();
        }
        let p = item::mk(
            K::Pop {
                order: 0,
                resolved_value: None,
            },
            None,
            None,
            super::item::prec::NOPRECEDENCE,
            None,
        );
        self.underflow_pop = Some(p.clone());
        p
    }

    /// `pop()`.
    pub fn pop(&mut self) -> It {
        if !self.output_queue.is_empty() {
            let old_queue = std::mem::take(&mut self.output_queue);
            let out = self.connected_output.clone();
            if let Some(out) = out {
                self.finish_block(&out, false);
                out.borrow_mut().extend(old_queue);
            }
        }
        if self.items.is_empty() {
            if let Some(out) = self.connected_output.clone() {
                self.move_to_stack(&out);
                if !self.items.is_empty() {
                    return self.pop();
                }
                return self.resurrect_from_output(&out, 0);
            }
        }
        if self.items.is_empty() {
            self.empty_pop_count += 1;
            return self.underflow_pop_item();
        }
        self.items.pop().unwrap()
    }

    /// The tail of `pop()`: pull the newest `PushItem` from the output back
    /// onto the stack (as a temporary / duplicate source / the bare value).
    fn resurrect_from_output(&mut self, out: &Output, start: usize) -> It {
        let found = {
            let mut outb = out.borrow_mut();
            let start = start.min(outb.len());
            let mut found = None;
            for i in (start..outb.len()).rev() {
                if is_block(&outb[i]) {
                    break;
                }
                if !matches!(&outb[i].borrow().k, K::Push { .. }) {
                    continue;
                }
                let Some(value) = outb[i].borrow().value.clone() else {
                    continue;
                };
                let kind_tag = match value.borrow().k {
                    K::SetTemporary { temp, .. } => Some(KOther::SetTemp(temp)),
                    K::DuplicateSource { .. } => Some(KOther::DupSource),
                    K::Duplicate { temp } => Some(KOther::DupOf(temp)),
                    K::Temporary { temp } => Some(KOther::TempOf(temp)),
                    _ => Some(KOther::Other),
                };
                let item = match kind_tag {
                    Some(KOther::SetTemp(temp)) => {
                        outb[i] = value.clone();
                        item::mk(
                            K::Temporary { temp },
                            None,
                            None,
                            super::item::prec::PRIMARY,
                            Some(value),
                        )
                    }
                    Some(KOther::DupSource) => {
                        outb.remove(i);
                        value
                    }
                    Some(KOther::DupOf(temp)) => {
                        outb.remove(i);
                        item::mk(
                            K::Temporary { temp },
                            None,
                            None,
                            super::item::prec::PRIMARY,
                            Some(value),
                        )
                    }
                    Some(KOther::TempOf(_)) => {
                        outb.remove(i);
                        value
                    }
                    _ => {
                        let temp = *self.max_temp.borrow_mut() + 1;
                        *self.max_temp.borrow_mut() = temp;
                        let st = item::mk(
                            K::SetTemporary {
                                temp,
                                declaration: false,
                                ref_count: 1,
                                suffix: "push".to_string(),
                            },
                            None,
                            None,
                            super::item::prec::ASSIGNMENT,
                            Some(value.clone()),
                        );
                        outb[i] = st;
                        item::mk(
                            K::Temporary { temp },
                            None,
                            None,
                            super::item::prec::PRIMARY,
                            Some(value),
                        )
                    }
                };
                found = Some(item);
                break;
            }
            found
        };
        if let Some(item) = found {
            return item;
        }

        let is_connected = self
            .connected_output
            .as_ref()
            .is_some_and(|connected| Rc::ptr_eq(connected, out));
        if is_connected {
            if let Some(preceding) = self.preceding_output.clone() {
                if !Rc::ptr_eq(&preceding, out) {
                    return self.resurrect_from_output(&preceding, self.preceding_output_start);
                }
            }
        }
        self.underflow_pop_item()
    }

    /// `moveToStack(output)`: only when the stack is empty; trailing
    /// PushItems go back onto the stack.
    pub fn move_to_stack(&mut self, output: &Output) {
        if !self.items.is_empty() {
            return;
        }
        let mut outb = output.borrow_mut();
        let mut i = outb.len() as i64 - 1;
        while i >= 0 {
            if !matches!(outb[i as usize].borrow().k, K::Push { .. }) {
                break;
            }
            i -= 1;
        }
        i += 1;
        while (i as usize) < outb.len() {
            let pi = outb.remove(i as usize);
            let value = pi.borrow().value.clone();
            if let Some(v) = value {
                self.items.push(v);
            }
        }
    }

    /// `addToOutput(item)`.
    pub fn add_to_output(&mut self, item: It) {
        let to_connected = self.items.is_empty()
            || matches!(
                self.peek_borrow().borrow().k,
                K::Exception { .. } | K::NewActivation { .. }
            );
        if to_connected {
            if let Some(out) = &self.connected_output {
                out.borrow_mut().push(item);
            }
            return;
        }
        let is_exit = matches!(
            &item.borrow().k,
            K::ScriptEnd | K::ReturnValue | K::ReturnVoid | K::Throw
        );
        self.output_queue.push(item);
        if is_exit {
            let out = self.connected_output.clone();
            if let Some(out) = out {
                self.finish_block(&out, false);
            }
        }
    }

    fn peek_borrow(&self) -> Rc<std::cell::RefCell<super::item::Item>> {
        self.items.last().unwrap().clone()
    }

    /// `finishBlock(output, makeBranch)`: the buffered queue merges into the
    /// output and remaining stack values flow out as PushItems.
    pub fn finish_block(&mut self, output: &Output, make_branch: bool) {
        if self.connected_output.is_none() {
            return;
        }
        if self.do_no_push_items_to_output {
            let q = std::mem::take(&mut self.output_queue);
            output.borrow_mut().extend(q);
            return;
        }
        let mut clen = output.borrow().len();
        let mut is_exit = false;
        if self.output_queue.last().is_some_and(|i| {
            matches!(
                &i.borrow().k,
                K::ScriptEnd | K::ReturnValue | K::ReturnVoid | K::Throw
            )
        }) {
            is_exit = true;
        }
        if clen > 0 && matches!(&output.borrow()[clen - 1].borrow().k, K::ScriptEnd) {
            clen -= 1;
            is_exit = true;
        }
        if clen > 0
            && matches!(
                &output.borrow()[clen - 1].borrow().k,
                K::ScriptEnd | K::ReturnValue | K::ReturnVoid | K::Throw
            )
        {
            is_exit = true;
            clen -= 1;
        }
        if clen > 0 && matches!(&output.borrow()[clen - 1].borrow().k, K::Break { .. }) {
            clen -= 1;
        }
        if clen > 0 && matches!(&output.borrow()[clen - 1].borrow().k, K::Continue { .. }) {
            clen -= 1;
        }
        for i in (0..self.items.len()).rev() {
            let p = self.items.remove(i);
            // BranchStackResistant (makeBranch skip) only exists on AS1/2
            // items; the AS3 pipeline never takes that branch
            if !matches!(&p.borrow().k, K::Pop { .. }) {
                let mut outb = output.borrow_mut();
                if is_exit {
                    outb.insert(clen, p);
                } else {
                    outb.insert(
                        clen,
                        item::mk(
                            K::Push { as_comment: false },
                            None,
                            None,
                            super::item::prec::NOPRECEDENCE,
                            Some(p),
                        ),
                    );
                }
            }
        }
        let q = std::mem::take(&mut self.output_queue);
        output.borrow_mut().extend(q);
    }

    /// `allowSwap(output)`.
    pub fn allow_swap(&mut self, output: &Output) {
        if !self.items.is_empty() {
            return;
        }
        let mut outb = output.borrow_mut();
        if outb.len() < 3 {
            return;
        }
        if !matches!(&outb[outb.len() - 1].borrow().k, K::Push { .. })
            || !matches!(&outb[outb.len() - 2].borrow().k, K::Push { .. })
            || !matches!(&outb[outb.len() - 3].borrow().k, K::SetTemporary { .. })
        {
            return;
        }
        let pi1 = outb[outb.len() - 1].borrow().value.clone();
        let Some(ti_item) = pi1 else { return };
        let (ti_temp, ti_value_ok) = match &ti_item.borrow().k {
            K::Temporary { temp } => (*temp, true),
            _ => (0, false),
        };
        if !ti_value_ok {
            return;
        }
        let st = outb[outb.len() - 3].clone();
        let (st_temp, st_suffix) = match &st.borrow().k {
            K::SetTemporary { temp, suffix, .. } => (*temp, suffix.clone()),
            _ => (0, String::new()),
        };
        if st_suffix != "swap" || st_temp != ti_temp {
            return;
        }
        let pi2 = outb[outb.len() - 2].borrow().value.clone();
        outb.pop();
        outb.pop();
        outb.pop();
        drop(outb);
        if let Some(v2) = pi2 {
            self.items.push(v2);
        }
        // The swap temporary and its only read are removed together. Push
        // the expression saved by that read back onto the stack; retaining
        // the Temporary item here leaves an unresolved `_temp_N` reference.
        self.items.push(item::through_duplicate(&ti_item));
    }

    /// `simplify()` (no-op: `Configuration.simplifyExpressions=false`).
    pub fn simplify(&mut self) {}
}

/// `instanceof Block` (graph items that carry statement lists).
fn is_block(it: &It) -> bool {
    matches!(
        it.borrow().k,
        K::Block { .. }
            | K::If { .. }
            | K::While { .. }
            | K::UniversalLoop { .. }
            | K::DoWhile { .. }
            | K::For { .. }
            | K::Switch { .. }
            | K::Goto { .. }
            | K::ForEachIn { .. }
            | K::ForIn { .. }
            | K::Try { .. }
            | K::Class { .. }
    )
}

/// Tag extracted from a PushItem payload before mutating the output (the
/// payload borrow must not span the mutation).
#[derive(PartialEq)]
enum KOther {
    SetTemp(i32),
    DupSource,
    DupOf(i32),
    TempOf(i32),
    Other,
}

/// The set of `bottomStackSetLocals` (`LinkedIdentityHashSet<SetLocalAVM2Item>`).
pub type BottomSetLocals = LinkedIdSet;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pop_recovers_duplicate_source_from_preceding_output() {
        let max_temp = Rc::new(RefCell::new(0));
        let source = item::mk(
            K::DuplicateSource {
                temp: 8,
                declaration: false,
            },
            None,
            None,
            super::super::item::prec::PRIMARY,
            None,
        );
        let push = item::mk(
            K::Push { as_comment: false },
            None,
            None,
            super::super::item::prec::NOPRECEDENCE,
            Some(source.clone()),
        );
        let preceding = Rc::new(RefCell::new(vec![push]));
        let current = Rc::new(RefCell::new(Vec::new()));
        let mut stack = Stack::new(max_temp);
        stack.set_connected_output(0, current);
        stack.set_preceding_output(Some(preceding.clone()), 0);

        let recovered = stack.pop();

        assert!(Rc::ptr_eq(&source, &recovered));
        assert!(preceding.borrow().is_empty());
        assert_eq!(stack.empty_pop_count, 0);
    }

    #[test]
    fn stack_detects_live_duplicate_temporary_references() {
        let max_temp = Rc::new(RefCell::new(0));
        let mut stack = Stack::new(max_temp);
        stack.push(item::mk(
            K::Duplicate { temp: 8 },
            None,
            None,
            super::super::item::prec::PRIMARY,
            None,
        ));

        assert!(stack.references_temporary(8));
        assert!(!stack.references_temporary(9));
    }
}

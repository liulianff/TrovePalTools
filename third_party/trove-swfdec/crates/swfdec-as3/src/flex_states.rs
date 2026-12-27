//! Flex HostComponentExtension checks [States] against the host's [SkinState].
//! The compiler may discard [States]. Recover only the skin's own literal
//! state array, never infer implemented states from the host requirements.
use crate::insn::{decode_insns, Insn};
use swfdec_abc::{
    model::{mn_kind, ns_kind},
    Abc,
};

fn qname(abc: &Abc, op: &Insn, package: &str, name: &str) -> bool {
    let Some(m) = op
        .values
        .first()
        .and_then(|&i| abc.pool.multiname(i as u32))
    else {
        return false;
    };
    m.kind == mn_kind::QNAME
        && abc.pool.string(m.name) == Some(name)
        && abc.pool.namespace(m.ns).is_some_and(|ns| {
            ns.kind == ns_kind::PACKAGE && abc.pool.string(ns.name) == Some(package)
        })
}

fn literal<'a>(abc: &'a Abc, op: &Insn) -> Option<&'a str> {
    if op.name != "pushstring" {
        return None;
    }
    abc.pool.string(*op.values.first()? as u32)
}

// Consume precisely one array expression, including nested override objects.
// Reject control flow, runtime names and any unrecognised stack effect.
fn overrides(abc: &Abc, ops: &mut std::slice::Iter<'_, Insn>) -> Option<()> {
    let mut depth = 0usize;
    loop {
        let op = ops.next()?;
        let consumed = match op.name {
            "pushstring" | "pushtrue" | "pushfalse" | "pushnull" | "pushint" | "pushuint"
            | "pushbyte" | "pushshort" | "pushdouble" | "getlocal0" | "getlocal1" | "getlocal2"
            | "getlocal3" | "getlocal" | "findpropstrict" => 0,
            "newobject" => (op.values[0] as usize).checked_mul(2)?,
            "newarray" => op.values[0] as usize,
            "constructprop" | "callproperty"
                if abc.pool.multiname(op.values[0] as u32)?.kind == mn_kind::QNAME =>
            {
                op.values[1] as usize + 1
            }
            _ => return None,
        };
        depth = depth.checked_sub(consumed)? + 1;
        if depth == 1 && op.name == "newarray" {
            return Some(());
        }
    }
}

fn state_names<'a>(abc: &'a Abc, code: &[Insn]) -> Option<Vec<&'a str>> {
    let mut ops = code.iter();
    let mut names = Vec::new();
    loop {
        let find = ops.next()?;
        if find.name == "newarray" {
            if names.is_empty() || find.values[0] as usize != names.len() || ops.next().is_some() {
                return None;
            }
            return Some(names);
        }
        if find.name != "findpropstrict"
            || !qname(abc, find, "mx.states", "State")
            || literal(abc, ops.next()?)? != "name"
        {
            return None;
        }
        let name = literal(abc, ops.next()?)?;
        if name.is_empty() || literal(abc, ops.next()?)? != "overrides" {
            return None;
        }
        overrides(abc, &mut ops)?;
        let obj = ops.next()?;
        let ctor = ops.next()?;
        if obj.name != "newobject"
            || obj.values != [2]
            || ctor.name != "constructprop"
            || ctor.values != [find.values[0], 1]
        {
            return None;
        }
        names.push(name);
    }
}

pub(super) fn annotation(abc: &Abc, iinit: u32) -> Option<String> {
    let body = &abc.bodies[super::body_ix_for(abc, iinit)?];
    let ops = decode_insns(&body.code).ok()?;
    let mut writes = ops.iter().enumerate().filter(|(_, op)| {
        matches!(op.name, "initproperty" | "setproperty") && qname(abc, op, "", "states")
    });
    let (end, write) = writes.next()?;
    if writes.next().is_some() || write.name != "initproperty" {
        return None;
    }
    let start = ops[..end]
        .iter()
        .rposition(|op| op.name == "findproperty" && op.values == write.values)?;
    let names = state_names(abc, &ops[start + 1..end])?;
    let args = names
        .iter()
        .map(|name| {
            format!(
                "\"{}\"",
                crate::fd::render::escape_action_script_string(name)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("   [States({args})]\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use swfdec_abc::model::{Multiname, Namespace};

    fn fixture() -> Abc {
        let mut abc = Abc::default();
        abc.pool.strings = ["mx.states", "State", "name", "normal", "overrides", "color"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        abc.pool.namespaces.push(Namespace {
            kind: ns_kind::PACKAGE,
            name: 1,
        });
        abc.pool.multinames.push(Multiname {
            kind: mn_kind::QNAME,
            name: 2,
            ns: 1,
            ns_set: 0,
            qname: 0,
            params: vec![],
        });
        abc
    }

    // [new State({name: "normal", overrides: [{name: "color"}]})]
    const ARRAY: &[u8] = &[
        0x5d, 1, 0x2c, 3, 0x2c, 4, 0x2c, 5, 0x2c, 3, 0x2c, 6, 0x55, 1, 0x56, 1, 0x55, 2, 0x4a, 1,
        1, 0x56, 1,
    ];

    #[test]
    fn nested_override_names_are_not_skin_states() {
        let abc = fixture();
        let ops = decode_insns(ARRAY).unwrap();
        assert_eq!(state_names(&abc, &ops), Some(vec!["normal"]));
    }

    #[test]
    fn unrelated_dynamic_or_incomplete_arrays_are_not_recovered() {
        let mut abc = fixture();
        for (index, value) in [(4, 0x62), (15, 2), (20, 0), (22, 2)] {
            let mut bytes = ARRAY.to_vec();
            bytes[index] = value;
            assert_eq!(state_names(&abc, &decode_insns(&bytes).unwrap()), None);
        }
        abc.pool.strings[0] = "other".into();
        assert_eq!(state_names(&abc, &decode_insns(ARRAY).unwrap()), None);
    }
}

//! Temporary: dump ChannelList static/instance traits + iinit.
use std::path::Path;

#[test]
fn diag_traits() {
    let raw = std::fs::read(Path::new(
        "D:/Game/Steam/steamapps/common/Trove/Games/Trove/Live/extracted/ui/chat.swf",
    ))
    .unwrap();
    let swf = swfdec_core::Swf::parse(&raw).unwrap();
    for (ti, t) in swf.timeline.tags.iter().enumerate() {
        if t.code != 82 {
            continue;
        }
        let mut pos = 4;
        while pos < t.body.len() && t.body[pos] != 0 {
            pos += 1;
        }
        let abc_name = String::from_utf8_lossy(&t.body[4..pos]).to_string();
        let bytes = &t.body[pos + 1..];
        let Ok(abc) = swfdec_abc::Abc::parse(bytes) else { continue };
        println!("DoABC[{}] name={} instances={} scripts={}", ti, abc_name, abc.instances.len(), abc.scripts.len());
        for (ix, inst) in abc.instances.iter().enumerate() {
            let mn = abc.pool.multiname(inst.name).unwrap();
            let name = abc.pool.string(mn.name).unwrap_or("");
            if (120..=130).contains(&ix) && name == "ChannelList" || (120..=130).contains(&ix) && name == "TextInput" {
                let mut tn: Vec<String> = inst.traits.iter().take(3).map(|t| abc.pool.string(t.name).unwrap_or("").to_string()).collect();
                let sup = abc.pool.multiname(inst.super_index).and_then(|m| abc.pool.string(m.name)).unwrap_or("*").to_string();
                println!("ix={} {} super={} traits[:3]={:?}", ix, name, sup, tn);
            }
            if name != "ChannelList" {
                continue;
            }
            println!("=== ChannelList instance_ix={} flags={:#04x} iinit={}", ix, inst.flags, inst.iinit);
            let ci = &abc.classes[ix];
            println!("--- static traits:");
            for t in &ci.traits {
                if let swfdec_abc::model::TraitData::Slot {
                    slot_id,
                    type_index,
                    value_index,
                    value_kind,
                } = &t.data
                {
                    let tn = abc.pool.multiname(*type_index).and_then(|mn| abc.pool.string(mn.name)).unwrap_or("*");
                    let val = if *value_index != 0 {
                        format!("vix={} kind={:#04x}", value_index, value_kind)
                    } else {
                        "none".into()
                    };
                    println!("  {} :{} [{}]", abc.pool.string(t.name).unwrap_or(""), tn, val);
                } else {
                    println!("  (other trait)");
                }
            }
            println!("--- instance traits:");
            for t in &inst.traits {
                println!("  {}", abc.pool.string(t.name).unwrap_or(""));
            }
            println!("--- iinit body found: {}", abc.bodies.iter().any(|b| b.method == inst.iinit));
            return;
        }
    }
}

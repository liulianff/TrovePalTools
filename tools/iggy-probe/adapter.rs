//! Optional, isolated-player-only field discovery. The original bytes and
//! signature catalog stay untouched. The helper passes only a tree of keys.
use super::*;
use swfdec_abc::{model::Namespace, Abc};
use swfdec_core::{container::Compression, swf::Swf, tags::code};

const CLASS: &str = "TrovePalInspectEI";
pub(super) const NOTICE: &str = "__TrovePal_Fields_v1";

fn adapt(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut movie = Swf::parse(bytes).map_err(|e| e.to_string())?;
    let mut first = None;
    let mut changed = false;
    for (i, tag) in movie.timeline.tags.iter_mut().enumerate() {
        let base = match tag.code {
            code::DO_ABC => 0,
            code::DO_ABC2 => {
                5 + tag
                    .body
                    .get(4..)
                    .and_then(|b| b.iter().position(|x| *x == 0))
                    .ok_or("DoABC2")?
            }
            _ => continue,
        };
        first.get_or_insert(i);
        let data = &tag.body[base..];
        let mut abc = Abc::parse(data).map_err(|e| e.to_string())?;
        let pool = &mut abc.pool;
        if pool.strings.iter().any(|s| s == CLASS || s == NOTICE) {
            return Err("reserved name".into());
        }
        let ids: Vec<_> = pool
            .multinames
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let ns = pool.namespace(m.ns)?;
                (m.kind == 7
                    && ns.kind == 0x16
                    && pool.string(ns.name) == Some("flash.external")
                    && pool.string(m.name) == Some("ExternalInterface"))
                .then_some(i)
            })
            .collect();
        if ids.is_empty() {
            continue;
        }
        pool.strings.push(String::new());
        pool.namespaces.push(Namespace {
            kind: 0x16,
            name: pool.strings.len() as u32,
        });
        pool.strings.push(CLASS.into());
        for id in ids {
            pool.multinames[id].name = pool.strings.len() as u32;
            pool.multinames[id].ns = pool.namespaces.len() as u32;
        }
        let mut body = tag.body[..base].to_vec();
        body.extend(abc.serialize());
        tag.edited_body = Some(body);
        changed = true;
    }
    if !changed {
        return Err("no ExternalInterface QName".into());
    }
    let helper = Swf::parse(include_bytes!("TrovePalInspectEI.swf")).map_err(|e| e.to_string())?;
    let mut abc = helper
        .timeline
        .tags
        .into_iter()
        .find(|t| t.code == code::DO_ABC2)
        .ok_or("helper ABC")?;
    let base = 5 + abc.body[4..]
        .iter()
        .position(|b| *b == 0)
        .ok_or("helper name")?;
    let mut body = vec![1, 0, 0, 0];
    body.extend_from_slice(CLASS.as_bytes());
    body.push(0);
    body.extend_from_slice(&abc.body[base..]);
    abc.edited_body = Some(body);
    movie.timeline.tags.insert(first.ok_or("ABC")?, abc);
    let out = movie.save(Compression::None).map_err(|e| e.to_string())?;
    if out.len() > 64 << 20 {
        return Err("64 MiB".into());
    }
    Ok(out)
}

pub(super) fn copy(bytes: &[u8]) -> Result<Vec<u8>, String> {
    #[cfg(feature = "embedded")]
    if crate::sandbox::restricted() {
        return adapt(bytes);
    }
    let _ = bytes;
    Err("AppContainer required".into())
}

fn unpack(value: &J) -> Option<J> {
    if value.as_f64() == Some(0.) {
        return Some(J::Null);
    }
    let (kind, items) = value.as_array()?.split_first()?;
    match kind.as_str()? {
        "a" => items
            .iter()
            .map(unpack)
            .collect::<Option<Vec<_>>>()
            .map(J::Array),
        "o" if items.len() % 2 == 0 => {
            let mut out = serde_json::Map::new();
            for pair in items.chunks_exact(2) {
                out.insert(pair[0].as_str()?.into(), unpack(&pair[1])?);
            }
            Some(J::Object(out))
        }
        _ => None,
    }
}

pub(super) unsafe fn notice(player: P, m: &Message) {
    if m.count != 3 {
        return;
    }
    let args = std::slice::from_raw_parts(m.args.as_ptr(), 3);
    let direction = decode(&args[0]);
    let name = decode(&args[1]);
    if matches!(direction.as_str(), Some("bind" | "unbind"))
        && name.as_str().is_some_and(|n| n.len() <= 256)
    {
        with(|s| {
            if s.audit {
                s.record(json!({"dir":"AS3","name":name,"action":direction}))
            }
        });
        return;
    }
    if !name.is_string() || args[2].tag != 10 {
        return;
    }
    let fields = values::read(player, &args[2], &J::Null)
        .ok()
        .and_then(|value| unpack(&value))
        .filter(values::valid);
    with(|d| {
        let packet = Some((name, fields));
        match direction.as_str() {
            Some("args") => d.args_hint = packet,
            Some("return") if d.parent.is_some() => d.result_hint = packet,
            _ => {}
        }
    });
}

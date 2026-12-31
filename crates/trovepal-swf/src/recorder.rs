//! Instrument SWF DoABC tags so calls/callbacks go through `trovepal.RecEI`.
//!
//! Only `flash.external::ExternalInterface` multiname references are redirected
//! to `trovepal::RecEI`. All other bytecode, symbols, and timeline tags stay intact.

use swfdec_abc::{
    model::{mn_kind, ns_kind, Namespace},
    Abc, ConstantPool,
};
use swfdec_core::{
    swf::Swf,
    tags::{code, Tag},
};

const REC_SWF: &[u8] = include_bytes!("../../../tools/iggy-probe/TrovePalRecEI.swf");
const PLACEHOLDER_SWF_NAME: &str = "__TROVEPAL_REC_SWF__";
const REC_PKG: &str = "trovepal";
const REC_CLS: &str = "RecEI";
const EI_PKG: &str = "flash.external";
const EI_CLS: &str = "ExternalInterface";

fn abc_prefix(tag_code: u16, body: &[u8]) -> Result<usize, String> {
    match tag_code {
        code::DO_ABC => Ok(0),
        code::DO_ABC2 => body
            .get(4..)
            .and_then(|s| s.iter().position(|&b| b == 0))
            .map(|n| n + 5)
            .ok_or_else(|| "Invalid DoABC2 header".to_string()),
        _ => Err("Not a DoABC tag".to_string()),
    }
}

fn ensure_string(pool: &mut ConstantPool, value: &str) -> u32 {
    if let Some(idx) = pool.strings.iter().position(|s| s == value) {
        return (idx + 1) as u32;
    }
    pool.strings.push(value.to_string());
    pool.strings.len() as u32
}

fn ensure_package_ns(pool: &mut ConstantPool, pkg: &str) -> u32 {
    let name_idx = ensure_string(pool, pkg);
    if let Some(idx) = pool
        .namespaces
        .iter()
        .position(|ns| ns.kind == ns_kind::PACKAGE && ns.name == name_idx)
    {
        return (idx + 1) as u32;
    }
    pool.namespaces.push(Namespace {
        kind: ns_kind::PACKAGE,
        name: name_idx,
    });
    pool.namespaces.len() as u32
}

fn is_ei_multiname(pool: &ConstantPool, mn_idx: usize) -> bool {
    let mn = &pool.multinames[mn_idx];
    if pool.string(mn.name) != Some(EI_CLS) {
        return false;
    }
    match mn.kind {
        mn_kind::QNAME => {
            matches!(
                pool.namespace(mn.ns),
                Some(ns) if ns.kind == ns_kind::PACKAGE && pool.string(ns.name) == Some(EI_PKG)
            )
        }
        mn_kind::MULTINAME => {
            let Some(set) = pool.ns_set(mn.ns_set) else {
                return false;
            };
            set.ns.iter().any(|&ns_id| {
                matches!(
                    pool.namespace(ns_id),
                    Some(ns) if ns.kind == ns_kind::PACKAGE && pool.string(ns.name) == Some(EI_PKG)
                )
            })
        }
        _ => false,
    }
}

fn abc_defines_rec_ei(abc: &Abc) -> bool {
    abc.instances.iter().any(|inst| {
        let Some(mn) = abc.pool.multiname(inst.name) else {
            return false;
        };
        mn.kind == mn_kind::QNAME
            && abc.pool.string(mn.name) == Some(REC_CLS)
            && matches!(
                abc.pool.namespace(mn.ns),
                Some(ns) if ns.kind == ns_kind::PACKAGE && abc.pool.string(ns.name) == Some(REC_PKG)
            )
    })
}

fn build_rec_abc_tag(swf_name: &str) -> Result<Tag, String> {
    let helper = Swf::parse(REC_SWF).map_err(|e| format!("parse TrovePalRecEI.swf: {e}"))?;
    let mut tag = helper
        .timeline
        .tags
        .into_iter()
        .find(|t| t.code == code::DO_ABC2)
        .ok_or_else(|| "TrovePalRecEI.swf missing DoABC2 tag".to_string())?;
    let start = abc_prefix(tag.code, &tag.body)?;
    let mut abc = Abc::parse(&tag.body[start..]).map_err(|e| format!("parse RecEI ABC: {e}"))?;
    let lower_name = swf_name.to_ascii_lowercase();
    let mut replaced = false;
    for s in &mut abc.pool.strings {
        if s == PLACEHOLDER_SWF_NAME {
            *s = lower_name.clone();
            replaced = true;
        }
    }
    if !replaced {
        return Err("TrovePalRecEI.swf missing SWF_NAME placeholder".to_string());
    }
    let mut body = tag.body[..start].to_vec();
    body.extend(abc.serialize());
    tag.body = body;
    tag.edited_body = None;
    Ok(tag)
}

/// Redirect `flash.external::ExternalInterface` references inside `bytes` to
/// `trovepal::RecEI` and inject the `RecEI` DoABC2 tag before the first ABC tag.
///
/// Returns `Ok(None)` when the SWF does not reference `ExternalInterface` or is
/// already instrumented.
pub fn instrument_swf(bytes: &[u8], swf_name: &str) -> Result<Option<Vec<u8>>, String> {
    let mut swf = Swf::parse(bytes).map_err(|e| format!("parse SWF {swf_name}: {e}"))?;
    let mut first_abc: Option<usize> = None;
    let mut patched_any = false;

    for (idx, tag) in swf.timeline.tags.iter_mut().enumerate() {
        if !matches!(tag.code, code::DO_ABC | code::DO_ABC2) {
            continue;
        }
        if first_abc.is_none() {
            first_abc = Some(idx);
        }
        let raw = tag.edited_body.as_deref().unwrap_or(&tag.body);
        let start = abc_prefix(tag.code, raw)?;
        let mut abc = Abc::parse(&raw[start..])
            .map_err(|e| format!("parse ABC #{idx} in {swf_name}: {e}"))?;
        if abc_defines_rec_ei(&abc) {
            return Ok(None);
        }
        let matches: Vec<usize> = (0..abc.pool.multinames.len())
            .filter(|&i| is_ei_multiname(&abc.pool, i))
            .collect();
        if matches.is_empty() {
            continue;
        }
        let rec_ns = ensure_package_ns(&mut abc.pool, REC_PKG);
        let rec_name = ensure_string(&mut abc.pool, REC_CLS);
        for i in matches {
            let mn = &mut abc.pool.multinames[i];
            mn.kind = mn_kind::QNAME;
            mn.ns = rec_ns;
            mn.ns_set = 0;
            mn.name = rec_name;
        }
        let mut new_body = raw[..start].to_vec();
        new_body.extend(abc.serialize());
        tag.edited_body = Some(new_body);
        patched_any = true;
    }

    if !patched_any {
        return Ok(None);
    }
    let insert_at = first_abc.ok_or_else(|| "missing ABC insertion point".to_string())?;
    let rec_tag = build_rec_abc_tag(swf_name)?;
    swf.timeline.tags.insert(insert_at, rec_tag);

    let out = swf
        .save(swf.header.compression)
        .map_err(|e| format!("save SWF {swf_name}: {e}"))?;
    Swf::parse(&out).map_err(|e| format!("re-parse instrumented SWF {swf_name}: {e}"))?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rec_swf_embeds_and_patches_placeholder() {
        let tag = build_rec_abc_tag("MessageDialog.SWF").unwrap();
        let start = abc_prefix(tag.code, &tag.body).unwrap();
        let abc = Abc::parse(&tag.body[start..]).unwrap();
        assert!(abc_defines_rec_ei(&abc));
        assert!(abc.pool.strings.iter().any(|s| s == "messagedialog.swf"));
        assert!(!abc.pool.strings.iter().any(|s| s == PLACEHOLDER_SWF_NAME));
    }

    #[test]
    fn instrument_swf_skips_already_instrumented_movie() {
        // TrovePalRecEI.swf itself defines RecEI and references real ExternalInterface.
        let res = instrument_swf(REC_SWF, "rec.swf").unwrap();
        assert!(res.is_none());
    }
}

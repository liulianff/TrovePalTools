//! ABC container parsing, following FFDec `ABC.read()` semantics exactly
//! (including its version gates and its tolerance of unknown namespace
//! kinds).

use crate::error::{AbcError, Result};
use crate::model::*;
use crate::read::AbcReader;

impl Abc {
    /// Parses a complete ABC container from `bytes`.
    pub fn parse(bytes: &[u8]) -> Result<Abc> {
        let mut r = AbcReader::new(bytes);
        parse_abc(&mut r, |_, _| {})
    }
}

/// True when the decimal pool is present (ABC minor >= 17).
fn has_decimal_support(minor: u16) -> bool {
    minor >= 17
}

/// True when the float pool is present (version >= 47.16).
fn has_float_support(major: u16, minor: u16) -> bool {
    major > 47 || (major == 47 && minor >= 16)
}

/// True when exception entries carry a `name_index` (version > 46.15).
fn has_exception_support(major: u16, minor: u16) -> bool {
    major > 46 || (major == 46 && minor > 15)
}

fn parse_abc(r: &mut AbcReader<'_>, mut mark: impl FnMut(Section, usize)) -> Result<Abc> {
    let minor = r.u16()?;
    let major = r.u16()?;

    let mut abc = Abc {
        minor,
        major,
        ..Default::default()
    };

    // ---- constant pool ----
    mark(Section::Pool, r.pos());
    let int_count = r.u30()?;
    for _ in 1..int_count {
        abc.pool.ints.push(r.s32()?);
    }

    mark(Section::Pool, r.pos());
    let uint_count = r.u30()?;
    for _ in 1..uint_count {
        abc.pool.uints.push(r.u32()?);
    }

    mark(Section::Pool, r.pos());
    let double_count = r.u30()?;
    for _ in 1..double_count {
        abc.pool.doubles.push(r.d64()?);
    }

    if has_decimal_support(minor) {
        mark(Section::Pool, r.pos());
        let decimal_count = r.u30()?;
        for _ in 1..decimal_count {
            abc.pool.decimals.push(r.decimal()?);
        }
    }

    if has_float_support(major, minor) {
        mark(Section::Pool, r.pos());
        let float_count = r.u30()?;
        for _ in 1..float_count {
            abc.pool.floats.push(r.f32()?);
        }
    }

    mark(Section::Pool, r.pos());
    let string_count = r.u30()?;
    for _ in 1..string_count {
        abc.pool.strings.push(r.cpool_string()?);
    }

    mark(Section::Pool, r.pos());
    let namespace_count = r.u30()?;
    for _ in 1..namespace_count {
        abc.pool.namespaces.push(read_namespace(r)?);
    }

    mark(Section::Pool, r.pos());
    let ns_set_count = r.u30()?;
    for _ in 1..ns_set_count {
        let count = r.u30()?;
        let mut ns = Vec::with_capacity(count as usize);
        for _ in 0..count {
            ns.push(r.u30()?);
        }
        abc.pool.ns_sets.push(NsSet { ns });
    }

    mark(Section::Pool, r.pos());
    let multiname_count = r.u30()?;
    for _ in 1..multiname_count {
        abc.pool.multinames.push(read_multiname(r)?);
    }

    // ---- method infos ----
    mark(Section::Pool, r.pos());
    let methods_count = r.u30()?;
    for _ in 0..methods_count {
        mark(Section::Method, r.pos());
        abc.methods.push(read_method_info(r)?);
    }
    mark(Section::Method, r.pos());

    // ---- metadata ----
    let metadata_count = r.u30()?;
    for _ in 0..metadata_count {
        let name = r.u30()?;
        let values_count = r.u30()?;
        let mut keys = Vec::with_capacity(values_count as usize);
        let mut values = Vec::with_capacity(values_count as usize);
        for _ in 0..values_count {
            keys.push(r.u30()?);
        }
        for _ in 0..values_count {
            values.push(r.u30()?);
        }
        abc.metadatas.push(MetadataInfo { name, keys, values });
    }

    // ---- classes ----
    let class_count = r.u30()?;
    for _ in 0..class_count {
        mark(Section::Class, r.pos());
        abc.instances.push(read_instance_info(r)?);
    }
    for _ in 0..class_count {
        mark(Section::Class, r.pos());
        let cinit = r.u30()?;
        let traits = read_traits(r)?;
        abc.classes.push(ClassInfo { cinit, traits });
    }
    mark(Section::Class, r.pos());

    // ---- scripts ----
    let script_count = r.u30()?;
    for _ in 0..script_count {
        let init = r.u30()?;
        let traits = read_traits(r)?;
        abc.scripts.push(ScriptInfo { init, traits });
    }

    // ---- method bodies ----
    mark(Section::BodyCount, r.pos());
    let bodies_count = r.u30()?;
    for _ in 0..bodies_count {
        mark(Section::Body, r.pos());
        let method = r.u30()?;
        let max_stack = r.u30()?;
        let local_count = r.u30()?;
        let init_scope_depth = r.u30()?;
        let max_scope_depth = r.u30()?;
        let code_length = r.u30()? as usize;
        let code = r.bytes(code_length)?.to_vec();
        let ex_count = r.u30()?;
        let mut exceptions = Vec::with_capacity(ex_count as usize);
        for _ in 0..ex_count {
            let start = r.u30()?;
            let end = r.u30()?;
            let target = r.u30()?;
            let type_index = r.u30()?;
            let name_index = if has_exception_support(major, minor) {
                r.u30()?
            } else {
                0
            };
            exceptions.push(ExceptionInfo {
                start,
                end,
                target,
                type_index,
                name_index,
            });
        }
        let traits = read_traits(r)?;
        abc.bodies.push(MethodBody {
            method,
            max_stack,
            local_count,
            init_scope_depth,
            max_scope_depth,
            code,
            exceptions,
            traits,
        });
    }

    mark(Section::Body, r.pos());
    Ok(abc)
}

/// Reads one namespace. Unknown kinds carry no name index in the file
/// (FFDec behavior); the stored name is 0 in that case.
fn read_namespace(r: &mut AbcReader<'_>) -> Result<Namespace> {
    let kind = r.u8()?;
    let name = if ns_kind::is_known(kind) { r.u30()? } else { 0 };
    Ok(Namespace { kind, name })
}

/// Reads one multiname. Unknown kinds are rejected like FFDec does.
fn read_multiname(r: &mut AbcReader<'_>) -> Result<Multiname> {
    let kind = r.u8()?;
    let mut mn = Multiname {
        kind,
        name: 0,
        ns: 0,
        ns_set: 0,
        qname: 0,
        params: Vec::new(),
    };
    match kind {
        mn_kind::QNAME | mn_kind::QNAMEA => {
            mn.ns = r.u30()?;
            mn.name = r.u30()?;
        }
        mn_kind::RTQNAME | mn_kind::RTQNAMEA => {
            mn.name = r.u30()?;
        }
        mn_kind::RTQNAMEL | mn_kind::RTQNAMELA => {}
        mn_kind::MULTINAME | mn_kind::MULTINAMEA => {
            mn.name = r.u30()?;
            mn.ns_set = r.u30()?;
        }
        mn_kind::MULTINAMEL | mn_kind::MULTINAMELA => {
            mn.ns_set = r.u30()?;
        }
        mn_kind::TYPENAME => {
            mn.qname = r.u30()?;
            let params_count = r.u30()?;
            for _ in 0..params_count {
                mn.params.push(r.u30()?);
            }
        }
        _ => {
            return Err(AbcError::BadData(format!(
                "unknown multiname kind 0x{kind:02X} at offset {}",
                r.pos() - 1
            )));
        }
    }
    Ok(mn)
}

fn read_method_info(r: &mut AbcReader<'_>) -> Result<MethodInfo> {
    let param_count = r.u30()?;
    let return_type = r.u30()?;
    let mut params = Vec::with_capacity(param_count as usize);
    for _ in 0..param_count {
        params.push(r.u30()?);
    }
    let name = r.u30()?;
    let flags = r.u8()?;

    let mut options = Vec::new();
    if flags & 8 != 0 {
        let option_count = r.u30()?;
        for _ in 0..option_count {
            options.push(OptionValue {
                value: r.u30()?,
                kind: r.u8()?,
            });
        }
    }

    let mut param_names = Vec::new();
    if flags & 128 != 0 {
        for _ in 0..param_count {
            param_names.push(r.u30()?);
        }
    }

    Ok(MethodInfo {
        params,
        return_type,
        name,
        flags,
        options,
        param_names,
    })
}

/// Reads a trait list (`traits_info` entries).
fn read_traits(r: &mut AbcReader<'_>) -> Result<Vec<Trait>> {
    let count = r.u30()?;
    let mut traits = Vec::with_capacity(count as usize);
    for _ in 0..count {
        traits.push(read_trait(r)?);
    }
    Ok(traits)
}

const TRAIT_METADATA_FLAG: u8 = 4; // (kind >> 4) & 4 == bit 6 (0x40) of the kind byte

fn read_trait(r: &mut AbcReader<'_>) -> Result<Trait> {
    let name = r.u30()?;
    let kind = r.u8()?;
    let kind_type = kind & 0x0f;

    let data = match kind_type {
        trait_kind::SLOT | trait_kind::CONST => {
            let slot_id = r.u30()?;
            let type_index = r.u30()?;
            let value_index = r.u30()?;
            let value_kind = if value_index != 0 { r.u8()? } else { 0 };
            TraitData::Slot {
                slot_id,
                type_index,
                value_index,
                value_kind,
            }
        }
        trait_kind::METHOD | trait_kind::GETTER | trait_kind::SETTER => TraitData::Method {
            disp_id: r.u30()?,
            method_info: r.u30()?,
        },
        trait_kind::CLASS => TraitData::Class {
            slot_id: r.u30()?,
            class_info: r.u30()?,
        },
        trait_kind::FUNCTION => TraitData::Function {
            slot_id: r.u30()?,
            method_info: r.u30()?,
        },
        _ => {
            return Err(AbcError::BadData(format!(
                "unknown trait kind 0x{kind:02X} at offset {}",
                r.pos() - 1
            )));
        }
    };

    let mut metadata = Vec::new();
    if (kind >> 4) & TRAIT_METADATA_FLAG != 0 {
        let metadata_count = r.u30()?;
        for _ in 0..metadata_count {
            metadata.push(r.u30()?);
        }
    }

    Ok(Trait {
        kind,
        name,
        data,
        metadata,
    })
}

fn read_instance_info(r: &mut AbcReader<'_>) -> Result<InstanceInfo> {
    const CLASS_PROTECTED_NS: u8 = 8;
    let name = r.u30()?;
    let super_index = r.u30()?;
    let flags = r.u8()?;
    let protected_ns = if flags & CLASS_PROTECTED_NS != 0 {
        r.u30()?
    } else {
        0
    };
    let interfaces_count = r.u30()?;
    let mut interfaces = Vec::with_capacity(interfaces_count as usize);
    for _ in 0..interfaces_count {
        interfaces.push(r.u30()?);
    }
    let iinit = r.u30()?;
    let traits = read_traits(r)?;
    Ok(InstanceInfo {
        name,
        super_index,
        flags,
        protected_ns,
        interfaces,
        iinit,
        traits,
    })
}


/// Locate pool tables and method bodies without normalizing their original encodings.
/// Each vector ends with a sentinel at the end of the last record.
pub fn record_offsets(bytes: &[u8]) -> Result<(Vec<usize>, Vec<usize>)> {
    let layout = record_layout(bytes)?;
    Ok((layout.pools, layout.bodies))
}

/// Byte boundaries for append-only ABC editing. Each record vector ends
/// with a sentinel. Classes cover instances first, then static records.
#[derive(Default)]
pub struct Layout {
    pub pools: Vec<usize>,
    pub methods: Vec<usize>,
    pub classes: Vec<usize>,
    pub body_count: usize,
    pub bodies: Vec<usize>,
}
pub fn record_layout(bytes: &[u8]) -> Result<Layout> {
    let mut v = Layout::default();
    parse_abc(&mut AbcReader::new(bytes), |part, at| match part {
        Section::Pool => v.pools.push(at),
        Section::Method => v.methods.push(at),
        Section::Class => v.classes.push(at),
        Section::BodyCount => v.body_count = at,
        Section::Body => v.bodies.push(at),
    })?;
    Ok(v)
}
enum Section {
    Pool,
    Method,
    Class,
    BodyCount,
    Body,
}

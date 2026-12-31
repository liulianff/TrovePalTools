//! Iggy 1.2.46 only. Paths and references never cross the player thread or
//! survive the invocation/callback that owns them.
use super::*;
use serde_json::{json, Value as J};
use std::sync::OnceLock;
type R<T> = Result<T, String>;
type Get<T> = unsafe extern "C" fn(P, P, P, *mut T) -> i32;
type Set<T> = unsafe extern "C" fn(P, P, P, T) -> i32;
type Unary = unsafe extern "C" fn(P) -> P;
type Path = unsafe extern "C" fn(P, P, P);
type Index = unsafe extern "C" fn(P, P, i32);
type RefFrom = unsafe extern "C" fn(P, i32) -> P;
type ReadText = unsafe extern "C" fn(P, P, P, u32, *mut u8, *mut u32) -> i32;
struct Api {
    array: RefFrom,
    object: Unary,
    global: unsafe extern "C" fn(P, *const u8) -> P,
    retain: unsafe extern "C" fn(P, u64, i32) -> P,
    from: RefFrom,
    free: unsafe extern "C" fn(P, P),
    root: Path,
    field: Path,
    index: Index,
    fast: unsafe extern "C" fn(P, *const u8, i32) -> P,
    kind: Get<u32>,
    length: Get<u32>,
    boolean: Get<i32>,
    number: Get<f64>,
    text: ReadText,
    put_ref: Set<P>,
    put_number: Set<f64>,
    put_bool: Set<i32>,
    put_text: SetText,
    identical: unsafe extern "C" fn(P, u64) -> i32,
    count: unsafe extern "C" fn(P) -> i32,
}
static API: OnceLock<Api> = OnceLock::new();
pub(super) unsafe fn init(h: P) {
    macro_rules! get {
        ($name:literal,$ty:ty) => {{
            let addr = GetProcAddress(h, concat!("Iggy", $name, "\0").as_ptr().cast());
            assert!(!addr.is_null(), $name);
            std::mem::transmute::<P, $ty>(addr)
        }};
    }
    API.get_or_init(|| Api {
        array: get!("ValueRefCreateArray", RefFrom),
        object: get!("ValueRefCreateEmptyObject", Unary),
        global: get!("ValueRefGetGlobal", unsafe extern "C" fn(P, *const u8) -> P),
        retain: get!(
            "ValueRefFromTempRef",
            unsafe extern "C" fn(P, u64, i32) -> P
        ),
        from: get!("ValueRefFromPath", RefFrom),
        free: get!("ValueRefFree", unsafe extern "C" fn(P, P)),
        root: get!("ValuePathFromRef", Path),
        field: get!("ValuePathMakeNameRefFast", Path),
        index: get!("ValuePathMakeArrayRef", Index),
        fast: get!(
            "PlayerCreateFastNameUTF8",
            unsafe extern "C" fn(P, *const u8, i32) -> P
        ),
        kind: get!("ValueGetTypeRS", Get<u32>),
        length: get!("ValueGetArrayLengthRS", Get<u32>),
        boolean: get!("ValueGetBooleanRS", Get<i32>),
        number: get!("ValueGetF64RS", Get<f64>),
        text: get!("ValueGetStringUTF8RS", ReadText),
        put_ref: get!("ValueSetValueRefRS", Set<P>),
        put_number: get!("ValueSetF64RS", Set<f64>),
        put_bool: get!("ValueSetBooleanRS", Set<i32>),
        put_text: get!("ValueSetStringUTF8RS", SetText),
        identical: get!(
            "IsValueRefSameObjectAsTempRef",
            unsafe extern "C" fn(P, u64) -> i32
        ),
        count: get!("DebugGetNumValueRef", unsafe extern "C" fn(P) -> i32),
    });
}
fn api() -> &'static Api {
    API.get().unwrap()
}
pub(super) unsafe fn count(player: P) -> i32 {
    (api().count)(player)
}
// Reuse input keys only if Iggy confirms the same native object was
// returned. The live input reference is owned by poll until invoke returns.
pub(super) unsafe fn echoed(args: &[Value], out: &Value) -> Option<usize> {
    if !matches!(out.tag, 10 | 11) {
        return None;
    }
    args.iter()
        .position(|v| v.tag == 9 && (api().identical)(v.data as P, out.raw) == 1)
}
pub fn undefined(v: &J) -> bool {
    v.get("$iggy").is_some_and(|x| x == "undefined") && v.as_object().is_some_and(|o| o.len() == 1)
}
fn key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 256
        && !k.contains('\0')
        && !matches!(k, "$iggy" | "__proto__" | "prototype" | "constructor")
}
pub fn valid(v: &J) -> bool {
    fn visit(v: &J, level: usize, left: &mut usize) -> bool {
        if level > 8 || *left == 0 {
            return false;
        }
        *left -= 1;
        match v {
            J::Object(o) => {
                undefined(v) || o.iter().all(|(k, x)| key(k) && visit(x, level + 1, left))
            }
            J::Array(a) => a.iter().all(|x| visit(x, level + 1, left)),
            J::Number(n) => n
                .as_f64()
                .is_some_and(|n| n.is_finite() && n.abs() <= 9007199254740991.),
            J::String(s) => s.len() <= 65536,
            _ => true,
        }
    }
    visit(v, 0, &mut 256) && (!v.is_object() && !v.is_array() || v.to_string().len() <= 65536)
}
pub fn same(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Array(a), J::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        (J::Object(a), J::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, x)| b.get(k).is_some_and(|y| same(x, y)))
        }
        (J::Number(a), J::Number(b)) => a.as_f64() == b.as_f64(),
        _ => a == b,
    }
}
#[derive(Default)]
#[repr(C, align(8))]
struct Location([u64; 5]);
impl Location {
    fn ptr(&mut self) -> P {
        self.0.as_mut_ptr().cast()
    }
    unsafe fn field(&mut self, player: P, parent: P, k: &str) -> R<()> {
        if !key(k) {
            return Err("无效的对象字段名".into());
        }
        let name = (api().fast)(player, k.as_ptr(), k.len() as i32);
        if name.is_null() {
            return Err("无法创建字段名".into());
        }
        (api().field)(self.ptr(), parent, name);
        Ok(())
    }
}
pub(super) struct Owned {
    player: P,
    handle: P,
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (api().free)(self.player, self.handle) }
    }
}
impl Owned {
    fn new(player: P, handle: P) -> R<Self> {
        if handle.is_null() {
            Err("Iggy 无法创建值引用".into())
        } else {
            Ok(Self { player, handle })
        }
    }
    unsafe fn root(&self, path: &mut Location) {
        (api().root)(path.ptr(), self.player, self.handle);
    }
    pub(super) fn arg(&self) -> Value {
        Value {
            tag: 9,
            data: self.handle as u64,
            ..Default::default()
        }
    }
    unsafe fn build(p: P, v: &J) -> R<Self> {
        let a = api();
        if undefined(v) {
            let r = Self::new(p, (a.global)(p, b"undefined\0".as_ptr()))?;
            let mut path = Location::default();
            r.root(&mut path);
            if get(a.kind, path.ptr())? != 1 {
                return Err("undefined 类型不匹配".into());
            }
            return Ok(r);
        }
        let mut path = Location::default();
        let mut child = Location::default();
        if v.is_null() {
            // In this build, a newly allocated array slot is initialized to null.
            let r = Self::new(p, (a.array)(p, 1))?;
            r.root(&mut path);
            (a.index)(child.ptr(), path.ptr(), 0);
            if get(a.kind, child.ptr())? != 2 {
                return Err("null 类型不匹配".into());
            }
            return Self::new(p, (a.from)(child.ptr(), 0));
        }
        if let Some(list) = v.as_array() {
            let obj = Self::new(p, (a.array)(p, list.len() as i32))?;
            obj.root(&mut path);
            for (i, val) in list.iter().enumerate() {
                (a.index)(child.ptr(), path.ptr(), i as i32);
                put(p, child.ptr(), val)?;
            }
            Ok(obj)
        } else {
            let obj = Self::new(p, (a.object)(p))?;
            obj.root(&mut path);
            for (k, val) in v.as_object().ok_or("需要对象")? {
                child.field(p, path.ptr(), k)?;
                put(p, child.ptr(), val)?;
            }
            Ok(obj)
        }
    }
    pub(super) unsafe fn input(p: P, v: &J) -> R<Self> {
        if !valid(v) {
            return Err("复杂值超出限制或包含保留字段".into());
        }
        Self::build(p, v)
    }
}
unsafe fn put(p: P, path: P, v: &J) -> R<()> {
    let a = api();
    let z = null_mut();
    let status = match v {
        J::Bool(b) => (a.put_bool)(path, z, z, i32::from(*b)),
        J::Number(n) => (a.put_number)(path, z, z, n.as_f64().ok_or("无效数值")?),
        J::String(s) => (a.put_text)(path, z, z, s.as_ptr(), s.len() as u32),
        _ => {
            let r = Owned::build(p, v)?;
            (a.put_ref)(path, z, z, r.handle)
        }
    };
    if status == 1 {
        Ok(())
    } else {
        Err(format!("Iggy 写入失败 {status}"))
    }
}
pub(super) unsafe fn respond(p: P, path: P, v: &J) -> R<()> {
    if !valid(v) {
        return Err("宿主响应超出限制".into());
    }
    put(p, path, v)
}
unsafe fn get<T: Default>(f: Get<T>, path: P) -> R<T> {
    let mut v = T::default();
    let code = f(path, null_mut(), null_mut(), &mut v);
    if code == 0 {
        Ok(v)
    } else {
        Err(format!("Iggy 读取失败 {code}"))
    }
}
struct Reader {
    p: P,
    left: usize,
    bytes: usize,
}
impl Reader {
    unsafe fn read(&mut self, path: P, shape: &J, level: usize) -> R<J> {
        if level > 8 || self.left == 0 {
            return Err("结果超过 8 层或 256 项".into());
        }
        self.left -= 1;
        let a = api();
        let mut child = Location::default();
        let ty = get(a.kind, path)?;
        match ty {
            1 => Ok(json!({"$iggy":"undefined"})),
            2 => Ok(J::Null),
            3 => Ok(json!(get(a.boolean, path)? != 0)),
            4 => {
                let n = get(a.number, path)?;
                if !n.is_finite() {
                    return Err("非有限数值".into());
                }
                Ok(json!(n))
            }
            5 | 6 => {
                let mut data = vec![0; 65537];
                let mut n = 0;
                let code = (a.text)(
                    path,
                    null_mut(),
                    null_mut(),
                    data.len() as u32,
                    data.as_mut_ptr(),
                    &mut n,
                );
                if code != 0 || n as usize > self.bytes {
                    return Err(format!("字符串过长或读取失败 {code}"));
                }
                self.bytes -= n as usize;
                data.truncate(n as usize);
                Ok(J::String(
                    String::from_utf8(data).map_err(|_| "无效 UTF-8")?,
                ))
            }
            10 => {
                let n = get(a.length, path)? as usize;
                if n > self.left {
                    return Err("数组过长".into());
                }
                let mut values = vec![];
                for i in 0..n {
                    (a.index)(child.ptr(), path, i as i32);
                    let hint = shape.get(i).or_else(|| shape.get(0)).unwrap_or(shape);
                    values.push(self.read(child.ptr(), hint, level + 1)?);
                }
                Ok(J::Array(values))
            }
            11 => {
                let Some(fields) = shape.as_object().filter(|_| !undefined(shape)) else {
                    return Ok(json!({"$iggy":"Object"}));
                };
                let mut values = serde_json::Map::new();
                for (key, hint) in fields {
                    child.field(self.p, path, key)?;
                    values.insert(
                        key.clone(),
                        self.read(child.ptr(), hint, level + 1)
                            .map_err(|e| format!("{key}: {e}"))?,
                    );
                }
                Ok(J::Object(values))
            }
            _ => Err(format!("暂不支持 Iggy 类型 {ty}")),
        }
    }
}
pub(super) unsafe fn read(p: P, v: &Value, shape: &J) -> R<J> {
    let r = Owned::new(p, (api().retain)(p, v.raw, 0))?;
    let mut path = Location::default();
    r.root(&mut path);
    Reader {
        p,
        left: 256,
        bytes: 65536,
    }
    .read(path.ptr(), shape, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reserve_tags_and_limit_trees() {
        assert!(valid(&json!([{"n":1.5,"k":null},{"$iggy":"undefined"}])));
        assert!(!valid(&json!({"$iggy":"Object"})));
        assert!(!valid(&json!({"$iggy":"undefined","n":1})));
        assert!(!valid(&json!({"__proto__":{}})));
        assert!(!valid(&J::Array(vec![J::Null; 256])));
        let mut deep = J::Null;
        for _ in 0..9 {
            deep = J::Array(vec![deep]);
        }
        assert!(!valid(&deep));
        assert!(same(&json!({"a":[1]}), &json!({"a":[1.0]})));
        assert!(!same(&json!([null]), &json!([{"$iggy":"undefined"}])));
    }
}

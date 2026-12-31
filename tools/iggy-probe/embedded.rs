//! Desktop-only entry point. No DLL or movie is executed in the UI process.
use flate2::read::ZlibDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};
const MOVIES: &[(&str, usize, &str)] = &[
    (
        "shortcuttray",
        129838,
        "645423BB620C189AC5C75158A33950DEFCA88AFBB86BA677F3CD5A8A0100BBF8",
    ),
    (
        "playerhud",
        273465,
        "092382F3477DEACEE2B51BB84E481627EC1CA85122478B44209172687B323E5E",
    ),
    (
        "compass",
        258839,
        "C3FF6508365EBA839D73E571406CA4B7841EC3DD9DFCF204619081BFADC5502E",
    ),
    (
        "chat",
        318302,
        "D6269688E08D9304FFED54EFBD3616CBF0C9E81FE7DA3DA42419D5EC642BE203",
    ),
    (
        "gems",
        242907,
        "440F8C6F77FCBE6E23C92D1294524826CE4941DB149732972208A53D3D797E2C",
    ),
    (
        "armorhud",
        67429,
        "137EDB9A1BF87D4C112EAB563D9A125C7EB604C91C3703A72513D565C2EBFA74",
    ),
];
const SHARED: &str = "5F86774F9EBB04D756F9690D6F0188DBDF9E1A6F8CAC06EA921ACD714FC4FE45";
const DLL: &str = "6FFA87B7613FA81A921552E922DAC277E4B39A68F9FB7686AF29E6792A6ADAE4";
pub fn hash(b: &[u8]) -> String {
    format!("{:X}", Sha256::digest(b))
}
pub fn uses_item_icons(b: &[u8]) -> bool {
    let sha = hash(b);
    let scene = match sha.as_str() {
        "9E570BD7050E0D91B526B4B569D4DAFAB7B1B29326605C12F67FDAE421C5A656" => Some("inventory"),
        "38B8D93616830C49BC9DF3932D40F611B5729E8A23EE9DF6E9B08E4AB67AD587" => Some("marketplace"),
        "2653C43DC6BF516024FF12354A326BAC7EB01D743FB00D8489495167591FCA4B" => Some("charsheet"),
        "6181E41F2769768B8EE47266137774B3F9F05F7E597063E2412CC3A4E9B641AB" => Some("tinyquestui"),
        "30FBAA3FD5208DAF0CC2906AE52C446C27B2F4143AEC7D4A539ACBA55F3D261F" => Some("tooltip"),
        "537BCD47B07D3D0F1759E4D808D8EFFBEDAB7A92DE58E8DCE3EC3D114BE58D96" => Some("worldtooltip"),
        _ => None,
    };
    scene.is_some_and(|name| crate::items::catalog().uses_icons(name))
}
pub fn identify(b: &[u8]) -> Option<&'static str> {
    MOVIES
        .iter()
        .find(|(_, len, digest)| b.len() == *len && hash(b) == *digest)
        .map(|m| m.0)
}
// Pinned SWF stage RECT scaled by an integer for the four HUDs.
pub fn dimensions(scene: &str) -> (u32, u32) {
    match scene {
        "chat" => (792, 720),
        "gems" | "console" => (396, 720),
        "armorhud" => (390, 456),
        "compass" => (1088, 104),
        "playerhud" => (930, 420),
        "shortcuttray" => (1050, 210),
        _ => (960, 540),
    }
}
pub fn verify_dll(dir: &Path) -> io::Result<()> {
    if hash(&fs::read(dir.join("iggy_w64.dll"))?) != DLL {
        return Err(io::Error::other("iggy_w64.dll SHA-256 mismatch"));
    }
    Ok(())
}
fn number(r: &mut impl Read) -> io::Result<usize> {
    let mut value = 0;
    for shift in (0..35).step_by(7) {
        let mut byte = [0];
        r.read_exact(&mut byte)?;
        value |= usize::from(byte[0] & 127) << shift;
        if byte[0] < 128 {
            return Ok(value);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}
pub(super) fn shared(dir: &Path) -> io::Result<Vec<u8>> {
    let ui = dir.join("ui");
    let data = fs::read(ui.join("index.tfi"))?;
    let mut r = data.as_slice();
    while !r.is_empty() {
        let len = number(&mut r)?;
        let (name, rest) = r.split_at_checked(len).ok_or(io::ErrorKind::InvalidData)?;
        r = rest;
        let (part, offset, size, _) = (
            number(&mut r)?,
            number(&mut r)?,
            number(&mut r)?,
            number(&mut r)?,
        );
        if name != b"uixbshared.swf" {
            continue;
        }
        if size != 55797 || offset > 256 * 1024 * 1024 {
            break;
        }
        let mut z = ZlibDecoder::new(fs::File::open(ui.join(format!("archive{part}.tfa")))?);
        io::copy(
            &mut Read::by_ref(&mut z).take(offset as u64),
            &mut io::sink(),
        )?;
        let mut b = vec![0; size];
        z.read_exact(&mut b)?;
        if hash(&b) == SHARED {
            return Ok(b);
        }
        break;
    }
    Err(io::Error::other("Missing or incompatible uixbshared.swf"))
}
fn translations(dir: &Path, lang: &str) -> io::Result<String> {
    let pattern =
        regex::bytes::Regex::new(r"(?-u)\x08([\x02-\x7f])(\$[a-zA-Z0-9_]+)\x18([\x01-\x7f])")
            .unwrap();
    let mut text = String::new();
    for f in fs::read_dir(dir.join("languages").join(lang))? {
        let path = f?.path();
        if path.extension().is_none_or(|ext| ext != "tfa") {
            continue;
        }
        let mut bytes = Vec::new();
        // TFA uses a sync-flushed zlib stream without a final trailer.
        let result = ZlibDecoder::new(fs::File::open(path)?)
            .take(64 << 20)
            .read_to_end(&mut bytes);
        if let Err(e) = result {
            if e.kind() != io::ErrorKind::UnexpectedEof {
                return Err(e);
            }
        }
        for c in pattern.captures_iter(&bytes) {
            let start = c.get(0).unwrap().end();
            if let Some(value) = bytes.get(start..start + c[3][0] as usize) {
                if c[1][0] as usize == c[2].len() && !value.iter().any(|b| b"\r\n\t\0".contains(b))
                {
                    text.push_str(&String::from_utf8_lossy(&c[2]));
                    text.push('\t');
                    text.push_str(&String::from_utf8_lossy(value));
                    text.push('\n');
                }
            }
        }
    }
    if !text.contains("$GemPowerRank\t") {
        return Err(io::Error::other("Missing UI strings"));
    }
    Ok(text)
}
fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<usize> {
    let mut value = 0usize;
    for shift in (0..28).step_by(7) {
        let b = *bytes.get(*pos)?;
        *pos += 1;
        value |= usize::from(b & 0x7f) << shift;
        if b < 0x80 {
            return Some(value);
        }
    }
    None
}
fn extract_lang_keys(
    dir: &Path,
    lang: &str,
    wanted: &std::collections::HashSet<&str>,
) -> io::Result<std::collections::BTreeMap<String, String>> {
    let mut out = std::collections::BTreeMap::new();
    for f in fs::read_dir(dir.join("languages").join(lang))? {
        let path = f?.path();
        if path.extension().is_none_or(|ext| ext != "tfa") {
            continue;
        }
        let mut bytes = Vec::new();
        let result = ZlibDecoder::new(fs::File::open(path)?)
            .take(64 << 20)
            .read_to_end(&mut bytes);
        if let Err(e) = result {
            if e.kind() != io::ErrorKind::UnexpectedEof {
                return Err(e);
            }
        }
        let mut scan = 0usize;
        while let Some(rel) = bytes[scan..].iter().position(|&b| b == 0x08) {
            let idx = scan + rel;
            scan = idx + 1;
            let mut p = idx + 1;
            let Some(klen) = read_varint(&bytes, &mut p) else {
                continue;
            };
            if !(2..=160).contains(&klen) || p + klen + 2 > bytes.len() || bytes[p] != b'$' {
                continue;
            }
            let key_bytes = &bytes[p..p + klen];
            let Ok(key) = std::str::from_utf8(key_bytes) else {
                continue;
            };
            if !wanted.contains(key) {
                continue;
            }
            p += klen;
            if bytes[p] != 0x18 {
                continue;
            }
            p += 1;
            let Some(vlen) = read_varint(&bytes, &mut p) else {
                continue;
            };
            if !(1..=4096).contains(&vlen) || p + vlen > bytes.len() {
                continue;
            }
            if let Ok(val) = std::str::from_utf8(&bytes[p..p + vlen]) {
                if !val.contains('\0') {
                    let clean = val.replace("\\n", "\n").trim().to_owned();
                    out.insert(key.to_owned(), clean);
                }
            }
        }
    }
    Ok(out)
}
pub(crate) fn stage_item_locale(dir: &Path, out: &Path, locale: &str) -> io::Result<()> {
    let wanted = crate::items::catalog().locale_keys();
    let en = extract_lang_keys(dir, "en", &wanted)?;
    let active = if locale != "en" {
        extract_lang_keys(dir, locale, &wanted).unwrap_or_default()
    } else {
        std::collections::BTreeMap::new()
    };
    let payload = serde_json::json!({ "en": en, "active": active });
    fs::write(out.join("item_locale.json"), payload.to_string())
}
pub(super) struct Assets {
    pub path: PathBuf,
    pub shared: Vec<u8>,
    pub swf: Vec<u8>,
    pub text: String,
    pub item_locale: serde_json::Value,
    pub locale: &'static str,
    pub textures: bool,
}
pub(super) static ASSETS: OnceLock<Assets> = OnceLock::new();
pub const MAX_MOVIE: usize = 32 << 20;
pub fn valid_scene(scene: &str) -> bool {
    matches!(scene, "custom" | "console") || MOVIES.iter().any(|m| m.0 == scene)
}
pub fn eligible(b: &[u8]) -> bool {
    (12..=MAX_MOVIE).contains(&b.len())
        && matches!(&b[..3], b"FWS" | b"CWS")
        && (12..=64 << 20).contains(&u32::from_le_bytes(b[4..8].try_into().unwrap()))
}
// Decode only the SWF RECT header. Keep tested originals at their reference sizes.
// A mod can change the aspect ratio without changing the file name.
pub fn movie_size(scene: &str, b: &[u8]) -> (u32, u32) {
    if let Some(id) = identify(b) {
        return dimensions(id);
    }
    let Some(mut data) = b.get(8..) else {
        return dimensions(scene);
    };
    let mut rect = [0u8; 17];
    let result = if b.starts_with(b"CWS") {
        ZlibDecoder::new(data).read_exact(&mut rect)
    } else {
        data.read_exact(&mut rect)
    };
    let bits = usize::from(rect[0] >> 3);
    if result.is_err() || bits == 0 {
        return dimensions(scene);
    }
    let coord = |i: usize| {
        let mut value = 0i32;
        for pos in 5 + i * bits..5 + (i + 1) * bits {
            value = value << 1 | i32::from((rect[pos / 8] >> (7 - pos % 8)) & 1);
        }
        (value << (32 - bits)) >> (32 - bits)
    };
    let (w, h) = (coord(1) - coord(0), coord(3) - coord(2));
    if w <= 0 || h <= 0 {
        return dimensions(scene);
    }
    let scale = (1280. / f64::from(w)).min(720. / f64::from(h));
    let scaled = |n| (f64::from(n) * scale).round().max(1.) as u32;
    (scaled(w), scaled(h))
}
pub(super) fn dictionary(dir: &Path, chinese: bool) -> io::Result<(String, &'static str)> {
    let mut text = translations(dir, "en")?;
    let mut locale = "en";
    if chinese && Path::new("C:/Windows/Fonts/simhei.ttf").is_file() {
        for lang in ["zh-Hans", "zh"] {
            if let Ok(extra) = translations(dir, lang) {
                text.push_str(&extra);
                locale = lang;
                break;
            }
        }
    }
    Ok((text, locale))
}
fn isolated() -> io::Result<()> {
    if !super::sandbox::restricted() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 10
        || !valid_scene(&args[2])
        || args[5] != "panel"
        || !matches!(args[3].parse::<u64>(), Ok(0..=86400))
        || args[4] != "default"
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let len: usize = args[9].parse().map_err(io::Error::other)?;
    if len > MAX_MOVIE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let dir = std::env::current_dir()?;
    verify_dll(&dir)?;
    let shared = fs::read(dir.join("shared.bin"))?;
    if hash(&shared) != SHARED {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut swf = vec![0; len];
    io::stdin().read_exact(&mut swf)?;
    if !eligible(&swf) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let locale = match args[7].as_str() {
        "zh-Hans" => "zh-Hans",
        "zh" => "zh",
        _ => "en",
    };
    let item_locale = fs::read_to_string(dir.join("item_locale.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    ASSETS
        .set(Assets {
            path: dir.join("iggy_w64.dll"),
            shared,
            swf,
            text: fs::read_to_string(dir.join("text.tsv"))?,
            item_locale,
            locale,
            textures: args[8] == "textures",
        })
        .ok()
        .unwrap();
    super::main();
    Ok(())
}
pub fn run() -> io::Result<()> {
    if std::env::args().nth(6).as_deref() == Some("isolated") {
        return isolated();
    }
    let dir = PathBuf::from(
        std::env::args_os()
            .nth(6)
            .ok_or(io::ErrorKind::InvalidInput)?,
    )
    .canonicalize()?;
    let scene = std::env::args().nth(2).unwrap_or_default();
    let id = if scene == "console" { "gems" } else { &scene };
    let size = MOVIES
        .iter()
        .find(|m| m.0 == id)
        .ok_or(io::ErrorKind::InvalidInput)?
        .1;
    if std::env::args().nth(5).as_deref() != Some("panel") {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut swf = vec![0; size];
    io::stdin().read_exact(&mut swf)?;
    if identify(&swf) != Some(id) {
        return Err(io::Error::other("SWF SHA-256 mismatch"));
    }
    let (text, locale) = dictionary(&dir, std::env::args().nth(7).as_deref() == Some("zh-Hans"))?;
    eprintln!("locale {locale}");
    let assets = Assets {
        path: dir.join("iggy_w64.dll"),
        shared: shared(&dir)?,
        text,
        item_locale: serde_json::Value::Null,
        locale,
        textures: std::env::args().nth(8).as_deref() == Some("textures"),
        swf,
    };
    verify_dll(&dir)?;
    ASSETS.set(assets).ok().unwrap();
    super::main();
    Ok(())
}
pub(super) fn publish(session: u64, frame: u64) {
    super::SCREEN.with_borrow(|s| {
        let mut out = io::stdout().lock();
        // The current GDI reference composites on black. Publish opaque BGRA.
        let mut pixels = Vec::with_capacity(s.w * s.h * 4);
        for &[r, g, b] in &s.pixels {
            pixels.extend_from_slice(&[b, g, r, 255]);
        }
        writeln!(out, "@frame {session} {frame} {} {}", s.w, s.h).unwrap();
        out.write_all(&pixels).unwrap();
        out.flush().unwrap();
    });
}
// The digest binds both geometry and original RGBA. Never replace a glyph patch
// or hand the decoder's allocation to Iggy. Keep GDraw's original handle.
pub(super) fn texture(width: usize, height: usize, pixels: &mut [u32]) {
    let Some(assets) = ASSETS.get() else { return };
    if pixels.is_empty() || pixels.len() > 4 * 1024 * 1024 {
        return;
    }
    let mut h = Sha256::new();
    h.update((width as u32).to_le_bytes());
    h.update((height as u32).to_le_bytes());
    for pixel in pixels.iter() {
        h.update(pixel.to_le_bytes());
    }
    let id = format!("{:X}", h.finalize());
    let path = Path::new("textures").join(format!("{id}.png"));
    let result = if !assets.textures {
        "original".into()
    } else {
        match fs::File::open(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => "original".into(),
            Err(e) => format!("rejected: {e}"),
            Ok(file) => match replace_png(io::BufReader::new(file), width, height, pixels) {
                Ok(()) => "replaced".into(),
                Err(e) => format!("rejected: {e}"),
            },
        }
    };
    super::bridge::texture(&id, width, height, &result);
}
fn replace_png(
    input: impl io::BufRead + io::Seek,
    width: usize,
    height: usize,
    pixels: &mut [u32],
) -> io::Result<()> {
    let mut reader = png::Decoder::new(input)
        .read_info()
        .map_err(io::Error::other)?;
    let info = reader.info();
    if (info.width as usize, info.height as usize) != (width, height)
        || info.color_type != png::ColorType::Rgba
        || info.bit_depth != png::BitDepth::Eight
        || info.animation_control.is_some()
    {
        return Err(io::Error::other("expected same-size RGBA8 PNG"));
    }
    let mut bytes = vec![0; pixels.len() * 4];
    reader.next_frame(&mut bytes).map_err(io::Error::other)?;
    reader.finish().map_err(io::Error::other)?;
    for (dest, b) in pixels.iter_mut().zip(bytes.chunks_exact(4)) {
        *dest = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    Ok(())
}

#[path="item_icons.rs"]
pub(crate) mod item_icons;

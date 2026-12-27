//! 通用小工具:哈希、base64、权限错误判定等。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// 字节的 SHA-256 小写 hex
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// 文件的 SHA-256 小写 hex
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 文件 SHA-256;失败返回空串(调用方按「未知」处理)
pub fn sha256_file_or_empty(path: &Path) -> String {
    sha256_file(path).unwrap_or_default()
}

/// 标准 base64(带填充)
pub fn b64_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// 标准 base64 解码
#[allow(dead_code)]
/// 当前本地时间 HH:MM:SS(toast 历史时间戳用)
pub fn now_hms() -> String {
    use chrono::Local;
    Local::now().format("%H:%M:%S").to_string()
}

/// Unix 秒（hosts 探测时间戳等）
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// 生成 16 字节随机数的 hex(32 字符 nonce)
pub fn nonce32() -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// 是否权限不足类错误:这类错误要明确提示「管理员身份/可写路径」
pub fn is_permission_error_msg(msg: &str) -> bool {
    let s = msg.to_lowercase();
    s.contains("access is denied")
        || s.contains("permission denied")
        || s.contains("拒绝访问")
        || s.contains("os error 5")
}

/// 进程是否管理员运行(委托 native)
#[allow(dead_code)]
pub fn is_elevated() -> bool {
    crate::native::is_elevated()
}

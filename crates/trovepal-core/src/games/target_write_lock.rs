//! 同一游戏目录的跨进程写入互斥。
//!
//! GPUI 与 NSH 是不同进程，但共享同一份核心文件操作。按游戏目录规范化后
//! 生成 Windows 命名互斥量，避免两个版本同时改写模组、CFG、字体或汉化文件。

#[cfg(windows)]
use std::ffi::c_void;
use std::marker::PhantomData;
use std::path::Path;
use std::rc::Rc;

use sha2::{Digest, Sha256};

#[cfg(windows)]
type Handle = isize;

#[cfg(windows)]
const WAIT_OBJECT_0: u32 = 0x0000_0000;
#[cfg(windows)]
const WAIT_ABANDONED: u32 = 0x0000_0080;
#[cfg(windows)]
const WAIT_TIMEOUT: u32 = 0x0000_0102;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *mut c_void, initial_owner: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn ReleaseMutex(handle: Handle) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetLastError() -> u32;
}

/// 线程绑定的 RAII 守卫。Windows mutex 必须由取得它的线程释放，因此禁止跨线程移动。
pub struct TargetWriteLock {
    #[cfg(windows)]
    handle: Handle,
    _thread_affine: PhantomData<Rc<()>>,
}

impl TargetWriteLock {
    /// 非阻塞取得目标目录写锁；已被 GPUI、NSH 或本进程另一任务占用时返回可重试错误。
    #[cfg(windows)]
    pub fn acquire(game_dir: &Path) -> Result<Self, String> {
        let name = mutex_name(game_dir)?;
        let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
        if handle == 0 {
            let code = unsafe { GetLastError() };
            return Err(format!("创建游戏目录写入锁失败（Windows 错误 {code}）"));
        }

        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_OBJECT_0 => Ok(Self {
                handle,
                _thread_affine: PhantomData,
            }),
            WAIT_ABANDONED => {
                crate::diag::warn(
                    "write-lock",
                    format!(
                        "取得前一进程异常退出后遗留的游戏目录锁 dir={}",
                        game_dir.display()
                    ),
                );
                Ok(Self {
                    handle,
                    _thread_affine: PhantomData,
                })
            }
            WAIT_TIMEOUT => {
                unsafe { CloseHandle(handle) };
                Err("该游戏目录正由 TrovePal 的另一个操作写入，请稍后重试。".to_string())
            }
            code => {
                let last_error = unsafe { GetLastError() };
                unsafe { CloseHandle(handle) };
                Err(format!(
                    "取得游戏目录写入锁失败（等待结果 {code}，Windows 错误 {last_error}）"
                ))
            }
        }
    }

    #[cfg(not(windows))]
    pub fn acquire(_game_dir: &Path) -> Result<Self, String> {
        Ok(Self {
            _thread_affine: PhantomData,
        })
    }
}

#[cfg(windows)]
impl Drop for TargetWriteLock {
    fn drop(&mut self) {
        if unsafe { ReleaseMutex(self.handle) } == 0 {
            let code = unsafe { GetLastError() };
            crate::diag::error(
                "write-lock",
                format!("释放游戏目录写入锁失败 Windows 错误 {code}"),
            );
        }
        unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(any(windows, test))]
fn mutex_name(game_dir: &Path) -> Result<Vec<u16>, String> {
    let canonical = game_dir
        .canonicalize()
        .map_err(|e| format!("无法规范化游戏目录以取得写入锁: {e}"))?;
    let identity = canonical.to_string_lossy().to_lowercase();
    let digest = Sha256::digest(identity.as_bytes());
    let name = format!(r"Local\TrovePalTools.GameWrite.v1.{}", hex::encode(digest));
    Ok(name.encode_utf16().chain(std::iter::once(0)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::thread;

    fn temp_game_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-write-lock-{}-{}",
            std::process::id(),
            crate::util::nonce32()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn same_target_is_exclusive_between_threads_and_released() {
        let dir = temp_game_dir();
        let lock = TargetWriteLock::acquire(&dir).expect("first writer should acquire lock");

        let contender_dir = dir.clone();
        assert!(
            thread::spawn(move || TargetWriteLock::acquire(&contender_dir).is_err())
                .join()
                .unwrap()
        );

        drop(lock);
        let contender_dir = dir.clone();
        assert!(
            thread::spawn(move || TargetWriteLock::acquire(&contender_dir).is_ok())
                .join()
                .unwrap()
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lock_name_is_stable_for_the_same_canonical_target() {
        let dir = temp_game_dir();
        assert_eq!(mutex_name(&dir).unwrap(), mutex_name(&dir).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }
}

//! 模组页文件监听:
//! - 当前目标 `mods` 目录(外部新增/删除 tmod)
//! - `ModCfgs` 目录与单独的 `Trove.cfg` 文件（游戏内启禁）
//!
//! 只在前端模组页挂载(`start_mods_watch`)时开启;窗口隐藏到托盘时 `suspend`,
//! 恢复窗口时 `resume`,避免托盘期间占用句柄/产生无意义事件。
//!
//! 与 Go v1.0.2 的差异:原版用 fsnotify(ReadDirectoryChangesW),这里用轻量轮询
//! (目录项指纹:文件名 + 大小 + 修改时间),1.2s 一次,不需要额外依赖,行为等价。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_millis(1200);

pub struct ModWatch {
    emit: Arc<dyn Fn(&str) + Send + Sync>,
    worker: Mutex<Option<Worker>>,
}

#[derive(Clone)]
pub(crate) struct ConfigWatch {
    pub path: PathBuf,
    pub emit: Arc<dyn Fn(&str) + Send + Sync>,
}

const RUNNING: u8 = 0;
const SUSPENDED: u8 = 1;
const STOPPED: u8 = 2;

struct Worker {
    state: Arc<AtomicU8>,
    thread: std::thread::Thread,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.state.store(STOPPED, Ordering::Release);
        self.thread.unpark();
    }
}

impl ModWatch {
    pub fn new(emit: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        Self {
            emit,
            worker: Mutex::new(None),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Worker>> {
        self.worker.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 开始监听目标目录。
    pub fn start(&self, target_id: &str, dirs: Vec<PathBuf>) {
        self.start_with_config(target_id, dirs, None);
    }

    pub(crate) fn start_with_config(
        &self,
        target_id: &str,
        dirs: Vec<PathBuf>,
        config: Option<ConfigWatch>,
    ) {
        let mut worker = self.lock();
        *worker = None;
        if dirs.is_empty() {
            return;
        }
        // 目录不存在时先创建:mods 目录/游戏配置目录缺失时也能开始监听
        for d in &dirs {
            if let Err(e) = std::fs::create_dir_all(d) {
                crate::diag::warn(
                    "watch",
                    format!("监听前创建目录失败 dir={} err={e}", d.display()),
                );
            }
        }
        let state = Arc::new(AtomicU8::new(RUNNING));
        let mode = state.clone();
        let target = target_id.to_owned();
        let emit = self.emit.clone();
        let handle = std::thread::spawn(move || {
            let mut last = fingerprint(&dirs);
            let mut last_cfg = config.as_ref().and_then(|c| file_stamp(&c.path));
            loop {
                // 保留上次可见时的指纹。恢复时立即比较，避免隐藏期间的变化被当成初始值。
                match mode.load(Ordering::Acquire) {
                    STOPPED => break,
                    SUSPENDED => std::thread::park(),
                    _ => std::thread::park_timeout(POLL_INTERVAL),
                }
                if mode.load(Ordering::Acquire) != RUNNING {
                    continue;
                }
                let fp = fingerprint(&dirs);
                let cfg = config.as_ref().and_then(|c| file_stamp(&c.path));
                if mode.load(Ordering::Acquire) != RUNNING {
                    continue;
                }
                // 同一轮有目录变化时完整扫描也会读取启禁状态，只发一次。
                if fp != last {
                    last = fp;
                    emit(&target);
                } else if cfg != last_cfg {
                    if let Some(c) = &config {
                        (c.emit)(&target);
                    }
                }
                last_cfg = cfg;
            }
        });
        *worker = Some(Worker {
            state,
            thread: handle.thread().clone(),
        });
    }

    pub fn stop(&self) {
        *self.lock() = None;
    }

    pub fn suspend(&self) {
        if let Some(worker) = self.lock().as_ref() {
            worker.state.store(SUSPENDED, Ordering::Release);
        }
    }

    pub fn resume(&self) {
        if let Some(worker) = self.lock().as_ref() {
            if worker.state.swap(RUNNING, Ordering::AcqRel) == SUSPENDED {
                worker.thread.unpark();
            }
        }
    }
}

fn file_stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let md = path.metadata().ok()?;
    Some((md.len(), md.modified().ok()))
}

// 保留原生文件名和时间，避免每次轮询都为整张列表格式化时间、拼接字符串。
#[derive(PartialEq, Eq)]
struct DirectoryStamp {
    modified: Option<SystemTime>,
    entries: Vec<(std::ffi::OsString, u64, Option<SystemTime>)>,
}

fn fingerprint(dirs: &[PathBuf]) -> Vec<DirectoryStamp> {
    dirs.iter()
        .map(|dir| {
            let mut entries = Vec::new();
            if let Ok(items) = std::fs::read_dir(dir) {
                for item in items.flatten() {
                    let md = item.metadata().ok();
                    entries.push((
                        item.file_name(),
                        md.as_ref().map_or(0, |m| m.len()),
                        md.and_then(|m| m.modified().ok()),
                    ));
                }
            }
            entries.sort_unstable();
            DirectoryStamp {
                modified: dir.metadata().and_then(|md| md.modified()).ok(),
                entries,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_compares_against_the_last_visible_snapshot() {
        use std::sync::mpsc;
        let root = std::env::temp_dir().join(format!(
            "trovepal-resume-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("sample.tmod");
        let (tx, rx) = mpsc::channel();
        let watch = ModWatch::new(Arc::new(move |target| {
            let _ = tx.send(target.to_owned());
        }));
        watch.start("live", vec![root.clone()]);
        // 等到线程确实采集过基线，不依赖线程启动时间。
        let mut ready = false;
        for i in 1..=40 {
            std::fs::write(&path, vec![0; i]).unwrap();
            if rx.recv_timeout(Duration::from_millis(100)).is_ok() {
                ready = true;
                break;
            }
        }
        assert!(ready);
        watch.suspend();
        std::fs::remove_file(&path).unwrap();
        assert!(rx
            .recv_timeout(POLL_INTERVAL + Duration::from_millis(150))
            .is_err());
        watch.resume();
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), "live");
        watch.suspend();
        watch.stop();
        watch.resume();
        assert!(watch.lock().is_none());
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn config_changes_are_distinct_from_mod_and_profile_changes() {
        let root = std::env::temp_dir().join(format!(
            "trovepal-watch-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dirs = [root.join("mods"), root.join("ModCfgs")];
        let cfg = root.join("Trove.cfg");
        std::fs::create_dir(&root).unwrap();
        for dir in &dirs {
            std::fs::create_dir(dir).unwrap();
        }
        let before = fingerprint(&dirs);
        assert!(file_stamp(&cfg).is_none());
        std::fs::write(&cfg, "[Mods]").unwrap();
        let stamp = file_stamp(&cfg).unwrap();
        std::fs::write(&cfg, "[Mods]\nDisabledMods=Trove-test-author").unwrap();
        assert_ne!(file_stamp(&cfg), Some(stamp));
        assert!(before == fingerprint(&dirs));
        for (dir, name) in dirs.iter().zip(["a.tmod", "a.cfg"]) {
            let path = dir.join(name);
            let empty = fingerprint(&dirs);
            std::fs::write(&path, "a").unwrap();
            let added = fingerprint(&dirs);
            assert!(empty != added);
            std::fs::write(&path, "bb").unwrap();
            assert!(added != fingerprint(&dirs));
            std::fs::remove_file(path).unwrap();
            assert!(added != fingerprint(&dirs));
        }
        std::fs::remove_file(cfg).unwrap();
        for dir in dirs {
            std::fs::remove_dir(dir).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
}

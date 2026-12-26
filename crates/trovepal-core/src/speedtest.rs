//! 线路测速：按「真实下载速度」给候选线路排序。
//!
//! 为什么需要：`.com` 与 `.cn` 指向同一后端，但链路差异很大（实测同一 25 MB
//! 制品：`.com` ≈ 84 KB/s，`.cn` ≈ 1.2 MB/s）。`endpoints` 默认的「`.com` 优先、
//! 失败回退」只在连不上时切换，慢但能连的线路会一直被使用；这里定期测速，
//! 让请求优先走当前更快的那条。
//!
//! 判定方式：并发请求两边的制品下载端点（`Range: bytes=0-262143`，只读前
//! 256 KiB），比「读到 256 KiB 的耗时」；后端不支持 Range 时回整包也只读前
//! 256 KiB 就断开，不浪费流量。结果写入 `endpoints` 的测速缓存，15 分钟内复用；
//! 两条都不通时缓存 60 秒，避免离线状态每个请求都探测一次。

use std::io::Read;
use std::time::{Duration, Instant};

use crate::diag;
use crate::endpoints;

/// 每条线路最多读多少字节用于测速（256 KiB 足以区分成倍差异，又不费流量）
const PROBE_BYTES: u64 = 256 * 1024;
/// 单条线路测速整体超时
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
/// 读到太少字节（错误页/被拦截）时视为 0，不参与排序
const MIN_BYTES: u64 = 32 * 1024;

/// 没有有效测速结果时，为官方双线路做一次测速并写入排序。
/// 非官方地址（自定义/自建）或单线路直接返回。
pub fn ensure(configured: &str) {
    let key = endpoints::normalize(configured);
    if !endpoints::is_official(&key) {
        return;
    }
    let bases = endpoints::candidates(&key);
    if bases.len() < 2 {
        return;
    }
    if endpoints::speed_order(&key, bases.len()).is_some() {
        return;
    }
    refresh(&key, &bases);
}

/// 并发测所有候选线路，按吞吐从高到低写入排序。
pub fn refresh(key: &str, bases: &[String]) {
    let handles: Vec<_> = bases
        .iter()
        .cloned()
        .map(|b| std::thread::spawn(move || probe(&b)))
        .collect();
    let scores: Vec<f64> = handles
        .into_iter()
        .map(|h| h.join().unwrap_or(0.0))
        .collect();

    let mut order: Vec<usize> = (0..bases.len()).collect();
    order.sort_by(|a, b| {
        scores[*b]
            .partial_cmp(&scores[*a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let ok = scores.iter().any(|s| *s > 0.0);
    diag::info(
        "net",
        format!(
            "线路测速 scores=[{}] order={:?} ok={ok}",
            scores
                .iter()
                .map(|s| format!("{s:.0}"))
                .collect::<Vec<_>>()
                .join(","),
            order
        ),
    );
    endpoints::set_speed_order(key, order.clone(), ok);
    if ok {
        endpoints::remember(key, order[0]);
    }
}

/// 单线路吞吐（字节/秒）；连不上、非 200、数据太少都返回 0。
fn probe(base: &str) -> f64 {
    let client = match reqwest::blocking::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .connect_timeout(Duration::from_secs(3))
        .build()
    {
        Ok(c) => c,
        Err(_) => return 0.0,
    };
    let url = format!("{base}/api/public/app/binary/download");
    let started = Instant::now();
    let resp = match client
        .get(&url)
        .header("Range", format!("bytes=0-{}", PROBE_BYTES - 1))
        .send()
    {
        Ok(r) => r,
        Err(_) => return 0.0,
    };
    if !resp.status().is_success() {
        return 0.0;
    }
    // 后端不支持 Range 时会回 200 整包：只读前 256 KiB 就断开
    let mut reader = resp.take(PROBE_BYTES);
    let mut buf = [0u8; 32 * 1024];
    let mut got: u64 = 0;
    while got < PROBE_BYTES {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => got += n as u64,
            Err(_) => break,
        }
    }
    if got < MIN_BYTES {
        return 0.0;
    }
    let secs = started.elapsed().as_secs_f64().max(0.001);
    got as f64 / secs
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    /// 简易 HTTP 假服务：对每个请求回 200 + `total` 字节，按 `chunk_delay` 分块慢发。
    fn serve(total: u64, chunk_delay: Option<Duration>) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                    );
                    if s.write_all(head.as_bytes()).is_err() {
                        return;
                    }
                    let block = vec![7u8; 32 * 1024];
                    let mut sent = 0u64;
                    while sent < total {
                        if s.write_all(&block).is_err() {
                            return;
                        }
                        sent += block.len() as u64;
                        if let Some(d) = chunk_delay {
                            std::thread::sleep(d);
                        }
                    }
                });
            }
        });
        (base, h)
    }

    #[test]
    fn probe_ranks_fast_line_first() {
        let (fast, _f) = serve(PROBE_BYTES, None);
        let (slow, _s) = serve(PROBE_BYTES, Some(Duration::from_millis(30)));
        let key = "speed:rank-test";
        refresh(key, &[slow.clone(), fast.clone()]);
        let order = endpoints::try_order(key, 2);
        assert_eq!(order[0], 1, "快线路（下标 1）应排第一，实际 {order:?}");
        assert!(endpoints::at(&[slow, fast], order[0]).contains("127.0.0.1"));
    }

    #[test]
    fn offline_probe_caches_failure_without_blocking_order() {
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let a = l.local_addr().unwrap();
            drop(l);
            format!("http://{a}")
        };
        let key = "speed:offline-test";
        refresh(key, &[dead.clone(), dead]);
        // 两条都不通：仍写入缓存（短 TTL），排序保持自然顺序，不会每个请求重新探测
        assert!(endpoints::speed_order(key, 2).is_some());
        assert_eq!(endpoints::try_order(key, 2), vec![0, 1]);
    }

    #[test]
    fn probe_returns_zero_on_error_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        assert_eq!(probe(&base), 0.0);
    }
}

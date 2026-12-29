    use super::*;

    /// 回归:后端 InstallerInfoDto 的 string? 字段为 null 时(Go 版宽容),
    /// serde 曾直接报 invalid type: null → 「检查汉化」弹「无法连接更新服务器」。
    /// 现在必须落成空串正常解析。
    #[test]
    fn installer_info_tolerates_null_strings() {
        let body = br#"{
            "languageCode": "zh-Hans",
            "version": null,
            "isLatest": true,
            "supported": true,
            "available": false,
            "building": false,
            "fileName": null,
            "sizeBytes": 0,
            "builtAt": null,
            "sha256": null,
            "downloadUrl": null,
            "message": null
        }"#;
        let info: InstallerInfo = serde_json::from_slice(body).expect("null 字段应被宽容解析");
        assert!(info.version.is_empty());
        assert!(info.sha256.is_empty());
        assert!(info.download_url.is_empty());
        assert!(!info.available);

        // 正常响应不受影响
        let ok: InstallerInfo = serde_json::from_str(
            r#"{"version":"3.5.9","sha256":"abc","sizeBytes":1,"available":true,
                "building":false,"downloadUrl":"/x","message":"ok"}"#,
        )
        .unwrap();
        assert_eq!(ok.version, "3.5.9");
        assert_eq!(ok.sha256, "abc");
    }

    #[test]
    fn download_progress_labels() {
        let done = 12 * 1024 * 1024 + 300 * 1024;
        let total = 45 * 1024 * 1024;
        let pr = DownloadProgress {
            done,
            total: Some(total),
        };
        assert_eq!(pr.label(), "12.3 MB / 45.0 MB");
        assert!((pr.pct() - 27.3).abs() < 0.5, "pct={}", pr.pct());

        // 总长度未知：只报已下载字节，百分比交给不定态进度条
        let unknown = DownloadProgress { done, total: None };
        assert_eq!(unknown.label(), "12.3 MB");
        assert_eq!(unknown.pct(), 0.0);

        assert_eq!(format_mb(0), "0.00 MB");
        assert_eq!(format_mb(150 * 1024 * 1024), "150 MB");
        assert_eq!(format_mb(1024 * 1024), "1.00 MB");
    }

    // ---- 线路回落（.com 失败 → .cn） ----

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::Arc;

    const INIT_OK: &str = r#"{"sessionId":"sess_test","secret":"c2VjcmV0"}"#;
    const INFO_OK: &str = r#"{"version":"3.6.3","sizeBytes":1,"available":true,"building":false}"#;

    /// 本机一个"必然拒绝连接"的地址：绑定后立刻释放端口
    fn dead_base() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        drop(l);
        format!("http://{a}")
    }

    /// 只按 path 回响应的处理器
    type Handler = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;
    /// 能看原始请求、并能附加响应头的处理器
    type RawHandler = Arc<dyn Fn(&str) -> (u16, String, String) + Send + Sync>;

    /// 极简 HTTP/1.1 假服务：每条连接读一次请求，按 path 回响应；返回 (base, 命中计数)
    fn fake_server(handler: Handler) -> (String, Arc<AtomicUsize>) {
        fake_server_full(Arc::new(move |req: &str| {
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let (status, body) = handler(path);
            (status, String::new(), body)
        }))
    }

    /// 可检查原始请求头，也可给握手响应添加 Date/Age 等头。
    fn fake_server_full(handler: RawHandler) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                h.fetch_add(1, SeqCst);
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, extra_headers, body) = handler(&req);
                let reason = match status {
                    200 => "OK",
                    403 => "Forbidden",
                    503 => "Service Unavailable",
                    _ => "Error",
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (base, hits)
    }

    fn ok_server(init: &'static str, info: &'static str) -> (String, Arc<AtomicUsize>) {
        fake_server(Arc::new(move |path: &str| {
            if path == "/api/auth/init-session" {
                (200, init.to_string())
            } else {
                (200, info.to_string())
            }
        }))
    }

    /// 主线路连不上 → 自动切到备用线路，并把备用线路记为当前线路
    #[test]
    fn fails_over_after_transport_error() {
        let dead = dead_base();
        let (backup, hits) = ok_server(INIT_OK, INFO_OK);
        let c = Client::with_bases("failover:transport", vec![dead, backup.clone()]);
        let info = c.get_info("zh-Hans").expect("应切到备用线路成功");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(c.base(), backup, "成功后应记住备用线路");
        assert!(hits.load(SeqCst) >= 2, "备用线路应收到握手 + 签名请求");
    }

    /// 网关 503 也算线路故障：换线路
    #[test]
    fn fails_over_after_gateway_503() {
        let (primary, primary_hits) = fake_server(Arc::new(|_| (503, "{}".to_string())));
        let (backup, _) = ok_server(INIT_OK, INFO_OK);
        let c = Client::with_bases("failover:503", vec![primary, backup.clone()]);
        let info = c.get_info("zh-Hans").expect("应切到备用线路成功");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(c.base(), backup);
        assert_eq!(primary_hits.load(SeqCst), 1, "主线路只应被试探一次");
    }

    /// 500 是后端/业务错误，不该换线路（换线路也不会变好）
    #[test]
    fn server_error_does_not_fail_over() {
        let (primary, _) = fake_server(Arc::new(|_| (500, r#"{"message":"boom"}"#.to_string())));
        let (backup, backup_hits) = fake_server(Arc::new(|_| (200, INFO_OK.to_string())));
        let c = Client::with_bases("no-failover:500", vec![primary, backup]);
        let err = c.get_info("zh-Hans").unwrap_err();
        assert!(err.contains("500"), "err={err}");
        assert_eq!(backup_hits.load(SeqCst), 0, "500 不应触发换线路");
    }

    /// 403 只在本线路上重建会话重试一次；重试成功后不再切换线路
    #[test]
    fn forbidden_retries_once_on_same_line() {
        let gets = Arc::new(AtomicUsize::new(0));
        let g = Arc::clone(&gets);
        let (srv, hits) = fake_server(Arc::new(move |path: &str| {
            if path == "/api/auth/init-session" {
                return (200, INIT_OK.to_string());
            }
            if g.fetch_add(1, SeqCst) == 0 {
                (403, r#"{"message":"Timestamp expired"}"#.to_string())
            } else {
                (200, INFO_OK.to_string())
            }
        }));
        let c = Client::with_bases("retry:403", vec![srv]);
        let info = c.get_info("zh-Hans").expect("重建会话后应成功");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(gets.load(SeqCst), 2, "首次 403 + 重试一次");
        assert_eq!(hits.load(SeqCst), 4, "握手、GET、再握手、再 GET");
    }

    fn header<'a>(request: &'a str, name: &str) -> &'a str {
        request
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name).then_some(value.trim())
            })
            .unwrap_or_else(|| panic!("缺少请求头 {name}"))
    }

    #[test]
    fn server_time_wins_over_local_clock() {
        let local_sec = wall_now_ms().unwrap().div_euclid(1000);
        let server_sec = local_sec + 300;
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&requests);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                return (
                    200,
                    "Date: Fri, 04 Dec 2026 15:38:45 GMT\r\n".to_string(),
                    format!(
                        r#"{{"sessionId":"sess_test","secret":"c2VjcmV0","serverTime":{server_sec},"refreshIn":480}}"#
                    ),
                );
            }
            captured.lock().unwrap().push(req.to_string());
            (200, String::new(), INFO_OK.to_string())
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        let requests = requests.lock().unwrap();
        let req = &requests[0];
        let ts: i64 = header(req, "X-Timestamp").parse().unwrap();
        assert!((ts - server_sec).abs() <= 3, "ts={ts} server={server_sec}");
        assert!((ts - local_sec).abs() >= 295);
        let nonce = header(req, "X-Nonce");
        let path = req
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap();
        let raw = format!("GET\n{path}\n\n{ts}\n{nonce}");
        let mut mac = HmacSha256::new_from_slice(b"secret").unwrap();
        mac.update(raw.as_bytes());
        let expected =
            base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        assert_eq!(header(req, "X-Signature"), expected);
    }

    #[test]
    fn date_header_fallback() {
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&requests);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                return (
                    200,
                    "Date: Fri, 04 Dec 2026 15:38:45 GMT\r\n".to_string(),
                    INIT_OK.to_string(),
                );
            }
            captured.lock().unwrap().push(req.to_string());
            (200, String::new(), INFO_OK.to_string())
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        let date_sec = chrono::DateTime::parse_from_rfc2822("Fri, 04 Dec 2026 15:38:45 GMT")
            .unwrap()
            .timestamp();
        let requests = requests.lock().unwrap();
        let ts: i64 = header(&requests[0], "X-Timestamp").parse().unwrap();
        assert!((ts - date_sec).abs() <= 3, "ts={ts} date={date_sec}");
        assert_eq!(c.base(), base);
    }

    #[test]
    fn lenient_server_time() {
        let date_sec = chrono::DateTime::parse_from_rfc2822("Fri, 04 Dec 2026 15:38:45 GMT")
            .unwrap()
            .timestamp();
        for sample in [
            r#""1764862725""#,
            "1764862725000",
            "-1",
            "1764862725.5",
            "null",
            "9223372036854775808",
        ] {
            let init =
                format!(r#"{{"sessionId":"sess_test","secret":"c2VjcmV0","serverTime":{sample}}}"#);
            let seen = Arc::new(Mutex::new(Vec::<String>::new()));
            let captured = Arc::clone(&seen);
            let (base, _) = fake_server_full(Arc::new(move |req| {
                if req.starts_with("POST /api/auth/init-session ") {
                    (
                        200,
                        "Date: Fri, 04 Dec 2026 15:38:45 GMT\r\n".to_string(),
                        init.clone(),
                    )
                } else {
                    captured.lock().unwrap().push(req.to_string());
                    (200, String::new(), INFO_OK.to_string())
                }
            }));
            Client::new(&base).get_info("zh-Hans").unwrap();
            let seen = seen.lock().unwrap();
            let ts: i64 = header(&seen[0], "X-Timestamp").parse().unwrap();
            assert!((ts - date_sec).abs() <= 3, "sample={sample} ts={ts}");
        }
    }

    #[test]
    fn no_time_source_falls_back_to_local() {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&seen);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                (200, String::new(), INIT_OK.to_string())
            } else {
                captured.lock().unwrap().push(req.to_string());
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        Client::new(&base).get_info("zh-Hans").unwrap();
        let seen = seen.lock().unwrap();
        let ts: i64 = header(&seen[0], "X-Timestamp").parse().unwrap();
        assert!((ts - wall_now_ms().unwrap().div_euclid(1000)).abs() <= 5);
    }

    #[test]
    fn recover_only_on_known_messages() {
        for message in ["Timestamp expired", "Session expired or invalid"] {
            let handshakes = Arc::new(AtomicUsize::new(0));
            let hs = Arc::clone(&handshakes);
            let gets = Arc::new(Mutex::new(Vec::<String>::new()));
            let captured = Arc::clone(&gets);
            let msg = message.to_string();
            let (base, _) = fake_server_full(Arc::new(move |req| {
                if req.starts_with("POST /api/auth/init-session ") {
                    hs.fetch_add(1, SeqCst);
                    return (200, String::new(), INIT_OK.to_string());
                }
                let mut seen = captured.lock().unwrap();
                seen.push(req.to_string());
                if seen.len() == 1 {
                    (403, String::new(), format!(r#"{{"message":"{msg}"}}"#))
                } else {
                    (200, String::new(), INFO_OK.to_string())
                }
            }));
            Client::new(&base).get_info("zh-Hans").unwrap();
            let gets = gets.lock().unwrap();
            assert_eq!(handshakes.load(SeqCst), 2, "message={message}");
            assert_eq!(gets.len(), 2, "message={message}");
            assert_ne!(header(&gets[0], "X-Nonce"), header(&gets[1], "X-Nonce"));
        }
        for message in ["Nonce reused", "Origin not allowed", "Invalid signature"] {
            let gets = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&gets);
            let msg = message.to_string();
            let (base, hits) = fake_server(Arc::new(move |path| {
                if path == "/api/auth/init-session" {
                    return (200, INIT_OK.to_string());
                }
                count.fetch_add(1, SeqCst);
                (403, format!(r#"{{"message":"{msg}"}}"#))
            }));
            let err = Client::new(&base).get_info("zh-Hans").unwrap_err();
            assert!(err.contains("403"));
            assert_eq!(gets.load(SeqCst), 1, "message={message}");
            assert_eq!(hits.load(SeqCst), 2);
        }
    }

    #[test]
    fn ticket_post_rebuilds_signature_after_403() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let posts = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&posts);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                hs.fetch_add(1, SeqCst);
                return (200, String::new(), INIT_OK.to_string());
            }
            let mut seen = captured.lock().unwrap();
            seen.push(req.to_string());
            if seen.len() == 1 {
                (
                    403,
                    String::new(),
                    r#"{"message":"Session expired or invalid"}"#.to_string(),
                )
            } else {
                (
                    200,
                    String::new(),
                    r#"{"url":"/api/download/file?ticket=abc"}"#.to_string(),
                )
            }
        }));
        let url = Client::new(&base)
            .issue_ticket_export_all("zh-Hans", "3.6.3")
            .unwrap();
        assert_eq!(url, format!("{base}/api/download/file?ticket=abc"));
        assert_eq!(handshakes.load(SeqCst), 2);
        let posts = posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert!(posts
            .iter()
            .all(|req| req.starts_with("POST /api/download/ticket ")));
        assert_ne!(header(&posts[0], "X-Nonce"), header(&posts[1], "X-Nonce"));
        assert_ne!(
            header(&posts[0], "X-Signature"),
            header(&posts[1], "X-Signature")
        );
    }

    #[test]
    fn calibrate_midpoint_and_wall_jump() {
        let sent = Instant::now();
        let recv = sent.checked_add(Duration::from_millis(5)).unwrap();
        let clock = calibrate(1_000, sent, recv, 1_005, 2_000, ClockSource::ServerTime).unwrap();
        assert_eq!(clock.anchor_mono, sent + Duration::from_millis(2));
        assert_eq!(clock.wall_at_sample_ms, 1_002);
        assert_eq!(clock.offset_ms, 998);
        assert_eq!(clock.anchor_server_ms, 2_000);
        assert!(calibrate(1_000, sent, recv, 4_000, 2_000, ClockSource::ServerTime).is_none());
        assert!(calibrate(
            1_000,
            sent,
            sent + Duration::from_millis(10_001),
            11_001,
            2_000,
            ClockSource::ServerTime
        )
        .is_none());
        assert!(calibrate(
            i64::MAX,
            sent,
            recv,
            i64::MAX,
            i64::MAX,
            ClockSource::ServerTime
        )
        .is_none());
        assert!(calibrate(
            i64::MIN,
            sent,
            recv,
            i64::MIN,
            i64::MAX,
            ClockSource::ServerTime
        )
        .is_none());
    }

    #[test]
    fn deadline_and_time_field_boundaries() {
        assert_eq!(session_deadlines(1_000_000, Some(480), None).0, 1_480_000);
        assert_eq!(session_deadlines(1_000_000, None, None).0, 1_300_000);
        assert_eq!(session_deadlines(1_000_000, Some(0), None).0, 1_300_000);
        assert_eq!(session_deadlines(1_000_000, Some(3601), None).0, 1_300_000);
        let (refresh, expires) = session_deadlines(1_000_000, Some(480), Some(1_300_000));
        assert_eq!(refresh, 1_480_000);
        assert_eq!(effective_deadline_ms(refresh, expires), 1_270_000);
        let (refresh, expires) = session_deadlines(1_000_000, None, Some(1_600_000));
        assert_eq!(effective_deadline_ms(refresh, expires), 1_570_000);
        let (refresh, expires) = session_deadlines(1_000_000, Some(480), Some(2_000_000));
        assert_eq!(effective_deadline_ms(refresh, expires), 1_480_000);
        let sample = serde_json::json!("2026-12-04T15:48:52.7690376+00:00");
        assert_eq!(
            parse_expires_at(&sample),
            Some(
                chrono::DateTime::parse_from_rfc3339(sample.as_str().unwrap())
                    .unwrap()
                    .timestamp_millis()
            )
        );
        assert_eq!(
            parse_server_time(&serde_json::json!(1_577_836_800)),
            Some(1_577_836_800_000)
        );
        assert_eq!(
            parse_server_time(&serde_json::json!(4_102_444_800_i64)),
            Some(4_102_444_800_000)
        );
        assert_eq!(
            parse_server_time(&serde_json::json!(4_102_444_801_i64)),
            None
        );
    }

    #[test]
    fn cached_handshake_retries_once() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                let n = hs.fetch_add(1, SeqCst);
                let extra = if n == 0 { "Age: 1\r\n" } else { "" };
                (200, extra.to_string(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        Client::new(&base).get_info("zh-Hans").unwrap();
        assert_eq!(handshakes.load(SeqCst), 2);
    }

    /// 一条线路的握手样本持续不可信（被缓存/过慢）时，换备用线路而不是整体失败
    #[test]
    fn cached_handshake_switches_line() {
        let (primary, primary_hits) = fake_server_full(Arc::new(|req| {
            if req.starts_with("POST /api/auth/init-session ") {
                (200, "Age: 1\r\n".to_string(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        let (backup, _) = ok_server(INIT_OK, INFO_OK);
        let c = Client::with_bases("cached-handshake:switch", vec![primary, backup.clone()]);
        let info = c.get_info("zh-Hans").expect("应切到备用线路");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(c.base(), backup);
        assert_eq!(primary_hits.load(SeqCst), 2, "每条线路的样本重取一次");
    }

    #[test]
    fn concurrent_requests_share_handshake() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server(Arc::new(move |path| {
            if path == "/api/auth/init-session" {
                hs.fetch_add(1, SeqCst);
                std::thread::sleep(Duration::from_millis(80));
                (200, INIT_OK.to_string())
            } else {
                (200, INFO_OK.to_string())
            }
        }));
        let client = Arc::new(Client::new(&base));
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let c = Arc::clone(&client);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    c.get_info("zh-Hans").unwrap();
                })
            })
            .collect();
        barrier.wait();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(handshakes.load(SeqCst), 1);
    }

    #[test]
    fn repeated_timestamp_403_enters_cooldown() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let gets = Arc::new(AtomicUsize::new(0));
        let g = Arc::clone(&gets);
        let (base, _) = fake_server(Arc::new(move |path| {
            if path == "/api/auth/init-session" {
                hs.fetch_add(1, SeqCst);
                (200, INIT_OK.to_string())
            } else {
                g.fetch_add(1, SeqCst);
                (403, r#"{"message":"Timestamp expired"}"#.to_string())
            }
        }));
        let c = Client::new(&base);
        assert!(c.get_info("zh-Hans").unwrap_err().contains("403"));
        assert_eq!(handshakes.load(SeqCst), 2);
        assert_eq!(gets.load(SeqCst), 2);
        let err = c.get_info("zh-Hans").unwrap_err();
        assert!(err.contains("冷却"), "err={err}");
        assert_eq!(handshakes.load(SeqCst), 2);
        assert_eq!(gets.load(SeqCst), 3);
    }

    /// 会话期限已过（长时间空闲 / 期限到达）→ 下一次请求重新握手
    #[test]
    fn stale_session_rehandshakes() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                hs.fetch_add(1, SeqCst);
                (200, String::new(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        {
            let mut g = c.lock_session();
            if let Some(s) = g.as_mut() {
                s.refresh_deadline_ms = 0; // 期限已过
            }
        }
        c.get_info("zh-Hans").unwrap();
        assert_eq!(handshakes.load(SeqCst), 2, "过期会话应重新握手");
    }

    /// 运行中本机时钟被拨动（墙钟与单调锚点偏离 >30s）→ 下一次请求触发重校准
    #[test]
    fn wall_clock_jump_triggers_recalibration() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                hs.fetch_add(1, SeqCst);
                (200, String::new(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        {
            let mut g = c.lock_session();
            if let Some(s) = g.as_mut() {
                // 模拟系统时间被拨动：墙钟相对服务器锚点偏移 5 分钟
                s.clock.offset_ms += 300_000;
            }
        }
        c.get_info("zh-Hans").unwrap();
        assert_eq!(handshakes.load(SeqCst), 2, "墙钟跳变应触发重新校准");
    }

    #[test]
    fn freshness_checks_expiry_and_wall_drift() {
        let wall = wall_now_ms().unwrap();
        let base_clock = Clock {
            anchor_server_ms: wall + 300_000,
            anchor_mono: Instant::now(),
            offset_ms: 300_000,
            source: ClockSource::ServerTime,
            wall_at_sample_ms: wall,
        };
        let mut session = Session {
            id: "s".into(),
            secret: b"secret".to_vec(),
            base: "http://example.invalid".into(),
            clock: base_clock,
            refresh_deadline_ms: wall + 600_000,
            expires_at_ms: None,
        };
        assert!(session.is_fresh());
        session.expires_at_ms = Some(wall + 300_020);
        assert!(!session.is_fresh(), "距到期不足 30 秒时应预刷新");
        session.expires_at_ms = None;
        session.clock.offset_ms += 31_000;
        assert!(!session.is_fresh(), "墙钟与单调锚点偏离应触发重校准");
        session.clock.source = ClockSource::LocalFallback;
        session.clock.anchor_server_ms = wall;
        session.clock.offset_ms = 0;
        assert!(session.is_fresh(), "本机降级也应用相同漂移检查");
    }

    #[test]
    fn late_403_keeps_new_session() {
        let base = "http://127.0.0.1:1".to_string();
        let client = Client::with_bases("late-403", vec![base.clone()]);
        let wall = wall_now_ms().unwrap();
        *client.lock_session() = Some(Session {
            id: "new".into(),
            secret: b"secret".to_vec(),
            base,
            clock: Clock {
                anchor_server_ms: wall,
                anchor_mono: Instant::now(),
                offset_ms: 0,
                source: ClockSource::LocalFallback,
                wall_at_sample_ms: wall,
            },
            refresh_deadline_ms: wall + 300_000,
            expires_at_ms: None,
        });
        client.reset_if_id("old");
        assert_eq!(client.lock_session().as_ref().unwrap().id, "new");
    }

    #[test]
    fn unrelated_403_body_is_bounded_and_marked() {
        let body = format!(r#"{{"message":"{}"}}"#, "x".repeat(5000));
        let (base, hits) = fake_server(Arc::new(move |path| {
            if path == "/api/auth/init-session" {
                (200, INIT_OK.to_string())
            } else {
                (403, body.clone())
            }
        }));
        let (status, response, _) = Client::new(&base)
            .signed_request("GET", "/api/Language/installer/info/zh-Hans", None)
            .unwrap();
        assert_eq!(status, 403);
        assert_eq!(response.len(), 4096);
        assert!(response.ends_with(b"...[truncated]"));
        assert_eq!(hits.load(SeqCst), 2, "非目标 403 不能重试");
    }

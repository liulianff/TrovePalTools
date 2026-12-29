    use super::*;

    #[test]
    fn parsed_catalog_keeps_hot_selection_private_and_detects_replacements() {
        let mut cache = ParsedCatalog::default();
        let mut first = cache.get_arc(ALL_JSON_FOR_CACHE.as_bytes()).unwrap().to_vec();
        apply_hot_refs(
            &mut first,
            &parse_hot_refs(HOT_JSON_FOR_CACHE.as_bytes()).unwrap(),
        );
        assert!(first[0].hot_file_id.is_some());
        assert!(cache.get_arc(ALL_JSON_FOR_CACHE.as_bytes()).unwrap()[0]
            .hot_file_id
            .is_none());
        let changed = ALL_JSON_FOR_CACHE.replace("9504", "9505");
        assert_eq!(cache.get_arc(changed.as_bytes()).unwrap()[0].id, "9505");
        assert!(cache.get_arc(b"{").is_err());
    }

    #[test]
    fn clear_parsed_catalog_cache_releases_memory_and_allows_reparse() {
        let mut cache = ParsedCatalog::default();
        assert_eq!(
            cache.get_arc(ALL_JSON_FOR_CACHE.as_bytes()).unwrap()[0].id,
            "9504"
        );
        assert!(!cache.source.is_empty());
        cache.clear();
        assert_eq!(cache.source.capacity(), 0);
        assert!(cache.items.is_empty());
        assert!(cache.file.is_none());
        assert_eq!(
            cache.get_arc(ALL_JSON_FOR_CACHE.as_bytes()).unwrap()[0].id,
            "9504"
        );

        let parsed = parse_all(ALL_JSON_FOR_CACHE.as_bytes()).unwrap();
        clear_parsed_catalog_cache();
        let reparsed = parse_all(ALL_JSON_FOR_CACHE.as_bytes()).unwrap();
        assert_eq!(parsed.len(), reparsed.len());
        assert_eq!(reparsed[0].id, "9504");
    }

    #[test]
    fn update_catalog_shared_reuses_arc_and_applies_hot_file_ids() {
        let (dir, _) = temporary_download_path();
        write_cache(&dir, CACHE_HOT, HOT_JSON_FOR_CACHE.as_bytes()).unwrap();
        let mut fetch_calls = 0usize;
        let first = update_catalog_shared_from_dir(&dir, || {
            fetch_calls += 1;
            Ok(ALL_JSON_FOR_CACHE.as_bytes().to_vec())
        })
        .unwrap();
        let second = update_catalog_shared_from_dir(&dir, || panic!("should reuse disk cache"))
            .unwrap();
        assert_eq!(fetch_calls, 1);
        assert!(Arc::ptr_eq(&first.all, &second.all));
        assert_eq!(
            first.hot_file_ids.get("9504").map(String::as_str),
            Some("99999")
        );

        let local = HashMap::from([("demo".to_string(), "old_hash".to_string())]);
        let resolved = HashMap::from([("old_hash".to_string(), "9504".to_string())]);
        let states_shared = install_states_with_hot(
            &first.all,
            &local,
            Some(&resolved),
            Some(&first.hot_file_ids),
        );
        let mut merged = first.all.to_vec();
        apply_hot_refs(&mut merged, &parse_hot_refs(HOT_JSON_FOR_CACHE.as_bytes()).unwrap());
        let states_merged = install_states(&merged, &local, Some(&resolved));
        assert_eq!(states_shared, states_merged);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn thumb_disk_cache_hits_and_evicts_oldest_over_limit() {
        let (dir, _) = temporary_download_path();
        let mut hits = 0usize;
        let url = "https://trovesaurus.com/images/demo.png";
        let first = fetch_image_bytes_cached_in(&dir, url, |_| {
            hits += 1;
            Ok(vec![1, 2, 3, 4])
        })
        .unwrap();
        let second = fetch_image_bytes_cached_in(&dir, url, |_| panic!("should hit thumb cache"))
            .unwrap();
        assert_eq!(hits, 1);
        assert_eq!(first, second);

        let base = SystemTime::now() - Duration::from_secs(300);
        for i in 0..5 {
            let p = dir.join(format!("item-{i}.bin"));
            std::fs::write(&p, vec![i as u8; 100]).unwrap();
            let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.set_modified(base + Duration::from_secs(i as u64 * 10))
                .unwrap();
        }
        trim_thumb_cache_dir(&dir, 300, 200);
        let remaining: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "bin"))
            .collect();
        let total: u64 = remaining.iter().map(|e| e.metadata().unwrap().len()).sum();
        assert!(total <= 200);
        assert!(!dir.join("item-0.bin").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn update_catalog_reuses_local_hot_selection() {
        let (dir, _) = temporary_download_path();
        write_cache(&dir, CACHE_HOT, HOT_JSON_FOR_CACHE.as_bytes()).unwrap();
        for cold in [true, false] {
            let all = update_catalog_from_dir(&dir, || {
                assert!(cold);
                Ok(ALL_JSON_FOR_CACHE.as_bytes().to_vec())
            })
            .unwrap();
            assert_eq!(all[0].hot_file_id.as_deref(), Some("99999"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hash_resolution_retries_only_missing_batches_and_expires_unknowns() {
        let resolver = HashResolver::default();
        let hashes: Vec<_> = (0..1001).map(|id| format!("{id:032x}")).collect();
        let sizes = std::cell::RefCell::new(Vec::new());
        let result = resolver.resolve(&hashes, |batch| {
            sizes.borrow_mut().push(batch.len());
            (batch.len() == 200).then(|| HashMap::from([(batch[0].clone(), "42".into())]))
        });
        assert!(result.is_none());
        assert_eq!(*sizes.borrow(), [200, 200, 200, 200, 200, 1]);
        let hits = resolver
            .resolve(&hashes, |pending| {
                assert_eq!(pending, &hashes[1000..]);
                Some(HashMap::new())
            })
            .unwrap();
        assert_eq!(hits.len(), 5);
        assert_eq!(
            resolver.resolve(&hashes[..2], |_| panic!()).unwrap().len(),
            1
        );
        resolver
            .entries
            .lock()
            .unwrap()
            .get_mut(&hashes[1])
            .unwrap()
            .expires = std::time::Instant::now();
        let hits = resolver
            .resolve(&[hashes[1].clone(), hashes[1].clone()], |pending| {
                assert_eq!(pending, &hashes[1..2]);
                Some(HashMap::from([(hashes[1].clone(), "43".into())]))
            })
            .unwrap();
        assert_eq!(hits[&hashes[1]], "43");
    }

    fn temporary_download_path() -> (PathBuf, PathBuf) {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "trovepal-catalog-body-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("test directory should be created");
        let path = dir.join("partial-download.bin");
        (dir, path)
    }

    struct CancelDuringRead {
        control: std::sync::Arc<CatalogDownloadControl>,
        sent: bool,
    }

    impl Read for CancelDuringRead {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if self.sent {
                return Ok(0);
            }
            self.sent = true;
            assert!(self.control.request_cancel());
            let chunk = b"partial";
            buffer[..chunk.len()].copy_from_slice(chunk);
            Ok(chunk.len())
        }
    }

    struct ReadFailureAfterChunk {
        sent: bool,
    }

    impl Read for ReadFailureAfterChunk {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if self.sent {
                return Err(std::io::Error::other("synthetic read failure"));
            }
            self.sent = true;
            let chunk = b"partial";
            buffer[..chunk.len()].copy_from_slice(chunk);
            Ok(chunk.len())
        }
    }

    struct PauseAfterFirstRead<R> {
        inner: R,
        first_read: Option<std::sync::mpsc::Sender<()>>,
        resume: std::sync::mpsc::Receiver<()>,
    }

    impl<R: Read> Read for PauseAfterFirstRead<R> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let read = self.inner.read(buffer)?;
            if read > 0 {
                if let Some(first_read) = self.first_read.take() {
                    first_read
                        .send(())
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                    self.resume
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                }
            }
            Ok(read)
        }
    }

    fn sample_mod() -> CatalogMod {
        serde_json::from_str(
            r#"{
                "id":"9504",
                "name":"Minimap",
                "type":"GUI",
                "subtype":"",
                "description":"A <b>minimap</b>&nbsp;for &quot;Trove&quot;&#33;",
                "date":"1665307230",
                "totaldownloads":"37570",
                "image":"https://trovesaurus.com/a.jpeg",
                "likes":"10",
                "obsolete":"0",
                "author":{"ID":"1","Username":"Someone"},
                "downloads":[{"modid":"9504","fileid":"12106","version":"1.5.1","date":"1665307230","downloads":"37570","changes":"<p>Fixed</p>","format":"TMOD","hash":"x"}]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn catalog_download_cancel_wins_before_import() {
        let control = CatalogDownloadControl::new();
        assert!(control.request_cancel());
        assert!(control.is_cancelled());
        assert!(!control.is_importing());
        assert!(!control.begin_import());
        assert!(!control.request_cancel());

        control.finish();
        assert!(!control.is_cancelled());
        assert!(!control.is_importing());
    }

    #[test]
    fn catalog_download_import_closes_cancellation_window() {
        let control = CatalogDownloadControl::new();
        assert!(control.begin_import());
        assert!(control.is_importing());
        assert!(!control.is_cancelled());
        assert!(!control.request_cancel());
        assert!(control.is_importing());

        control.finish();
        assert!(!control.is_importing());
        assert!(!control.request_cancel());
    }

    #[test]
    fn catalog_download_cancel_and_import_have_one_atomic_winner() {
        use std::sync::{Arc, Barrier};

        for _ in 0..128 {
            let control = Arc::new(CatalogDownloadControl::new());
            let start = Arc::new(Barrier::new(3));

            let cancel_control = Arc::clone(&control);
            let cancel_start = Arc::clone(&start);
            let cancel = std::thread::spawn(move || {
                cancel_start.wait();
                cancel_control.request_cancel()
            });

            let import_control = Arc::clone(&control);
            let import_start = Arc::clone(&start);
            let import = std::thread::spawn(move || {
                import_start.wait();
                import_control.begin_import()
            });

            start.wait();
            let cancel_won = cancel.join().expect("cancel thread should finish");
            let import_won = import.join().expect("import thread should finish");
            assert_ne!(cancel_won, import_won, "exactly one transition must win");
            assert_eq!(control.is_cancelled(), cancel_won);
            assert_eq!(control.is_importing(), import_won);
        }
    }

    #[test]
    fn cancelled_response_removes_partial_temp_file() {
        let (dir, path) = temporary_download_path();
        let control = std::sync::Arc::new(CatalogDownloadControl::new());
        let reader = CancelDuringRead {
            control: std::sync::Arc::clone(&control),
            sent: false,
        };

        let result = write_response_body_to_temp(reader, &path, &control, None, None)
            .expect("a cancellation is not a transfer error");
        assert!(matches!(result, BodyCopyOutcome::Cancelled(7)));
        assert!(!path.exists(), "partial download must be removed");
        std::fs::remove_dir_all(dir).expect("test directory should be removed");
    }

    #[test]
    fn failed_response_removes_partial_temp_file() {
        let (dir, path) = temporary_download_path();
        let control = CatalogDownloadControl::new();
        let reader = ReadFailureAfterChunk { sent: false };

        let failure = write_response_body_to_temp(reader, &path, &control, None, None)
            .expect_err("synthetic read error should fail the transfer");
        assert_eq!(failure.written, 7);
        assert_eq!(
            failure.user_message(),
            "读取下载文件失败: synthetic read failure"
        );
        assert!(!path.exists(), "partial download must be removed");
        std::fs::remove_dir_all(dir).expect("test directory should be removed");
    }

    #[test]
    fn completed_response_keeps_temp_file_contents() {
        let (dir, path) = temporary_download_path();
        let control = CatalogDownloadControl::new();

        let result = write_response_body_to_temp(&b"complete"[..], &path, &control, None, None)
            .expect("complete body should write successfully");
        assert!(matches!(result, BodyCopyOutcome::Complete(8)));
        assert_eq!(std::fs::read(&path).unwrap(), b"complete");
        std::fs::remove_dir_all(dir).expect("test directory should be removed");
    }

    #[test]
    fn reqwest_response_cancellation_removes_partial_temp_file() {
        use std::net::TcpListener;
        use std::time::Duration;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("local listener should bind");
        let address = listener
            .local_addr()
            .expect("listener address should exist");
        let url = format!("http://{address}/download");
        let (server_chunk_sent_tx, server_chunk_sent_rx) = std::sync::mpsc::channel();
        let (finish_response_tx, finish_response_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || -> std::io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte)? == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "request ended before headers completed",
                    ));
                }
                request.push(byte[0]);
                if request.len() > 64 * 1024 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "request headers exceeded test limit",
                    ));
                }
            }

            stream.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
            )?;
            let payload = vec![b'x'; 64 * 1024];
            write!(stream, "{:X}\r\n", payload.len())?;
            stream.write_all(&payload)?;
            stream.write_all(b"\r\n")?;
            stream.flush()?;
            server_chunk_sent_tx
                .send(())
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            finish_response_rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            stream.write_all(b"0\r\n\r\n")?;
            stream.flush()?;
            Ok(())
        });

        let response = reqwest::blocking::Client::new()
            .post(&url)
            .body("test")
            .send()
            .expect("local HTTP response should arrive");
        server_chunk_sent_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server should write the first response chunk");

        let (dir, path) = temporary_download_path();
        let control = std::sync::Arc::new(CatalogDownloadControl::new());
        let worker_control = std::sync::Arc::clone(&control);
        let (first_read_tx, first_read_rx) = std::sync::mpsc::channel();
        let (resume_reader_tx, resume_reader_rx) = std::sync::mpsc::channel();
        let reader = PauseAfterFirstRead {
            inner: response,
            first_read: Some(first_read_tx),
            resume: resume_reader_rx,
        };
        let worker_path = path.clone();
        let worker = std::thread::spawn(move || {
            write_response_body_to_temp(reader, &worker_path, &worker_control, None, None)
        });

        first_read_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reqwest should deliver a partial response body");
        assert!(
            control.request_cancel(),
            "cancellation should win while reading"
        );
        resume_reader_tx
            .send(())
            .expect("reader should resume after cancellation");
        finish_response_tx
            .send(())
            .expect("server should finish the chunked response");

        let result = worker
            .join()
            .expect("response reader thread should finish")
            .expect("cancellation should not be reported as a transfer error");
        assert!(matches!(result, BodyCopyOutcome::Cancelled(written) if written > 0));
        assert!(!path.exists(), "partial reqwest response must be removed");
        server
            .join()
            .expect("HTTP server thread should finish")
            .expect("local HTTP server should complete");
        std::fs::remove_dir_all(dir).expect("test directory should be removed");
    }

    #[test]
    fn parses_and_cleans_catalog_mod() {
        let mut mods = vec![sample_mod()];
        normalize_mods(&mut mods);
        let m = &mods[0];
        assert_eq!(m.name, "Minimap");
        assert_eq!(m.author_name(), "Someone");
        assert_eq!(m.total_downloads(), 37_570);
        assert_eq!(m.description, "A minimap for \"Trove\"!");
        assert_eq!(m.latest_file().unwrap().format, "tmod");
        assert_eq!(m.latest_file().unwrap().changes, "Fixed");
        assert!(!m.date_label().is_empty());
    }

    #[test]
    fn hot_refs_join_by_mod_id_and_keep_order() {
        let all = vec![sample_mod()];
        let refs = vec![HotRef {
            modfile_id: "99999".to_string(), // 目录快照里没有这个 fileid
            modid: "9504".to_string(),
            downloads: "68".to_string(),
        }];
        let hot = hot_from_refs(&all, &refs);
        assert_eq!(hot.len(), 1);
        assert_eq!(hot[0].hot_downloads, Some(68));
        // 精确 fileid 不存在 → 退回最新文件
        assert_eq!(
            hot[0].file_for("99999").map(|f| f.file_id.as_str()),
            Some("12106")
        );

        // 统一列表：热门标注合并进完整目录
        let mut data = CatalogData {
            all: all.clone(),
            hot,
            from_cache: false,
            all_fetched_at: 0,
            hot_fetched_at: 0,
        };
        data.merge_hot_into_all();
        assert!(data.all[0].is_hot());
        assert_eq!(data.all[0].hot_downloads, Some(68));
        assert!(data.all[0].selected_file().is_some());

        // 类型计数：数量降序
        let counts = kind_counts(&data.all);
        assert_eq!(counts, vec![("GUI".to_string(), 1)]);
    }

    #[test]
    fn download_rejects_bad_ids_before_network() {
        let f = CatalogFile {
            file_id: "not-numeric".to_string(),
            format: "tmod".to_string(),
            ..Default::default()
        };
        assert!(download_to_temp("9504", &f).is_err());
        let f2 = CatalogFile {
            file_id: "12".to_string(),
            format: "txt".to_string(),
            ..Default::default()
        };
        assert!(download_to_temp("9504", &f2).is_err());
    }

    #[test]
    fn formats_counts() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1000), "1,000");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }

    fn install_state_fixture() -> Vec<CatalogMod> {
        let mut m = sample_mod();
        m.id = "9504".into();
        if let Some(f) = m.downloads.first_mut() {
            f.hash = "aaaabbbbccccdddd0000000000000000".into();
        }
        vec![m]
    }

    fn local_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// 完整模式:命中最新哈希=已装且最新;只命中旧副本=需更新;
    /// 服务端没反查到的本地哈希与目录项互不相干。
    #[test]
    fn install_states_full_mode() {
        let all = install_state_fixture();
        let resolved = local_map(&[
            ("aaaabbbbccccdddd0000000000000000", "9504"), // 最新
            ("11112222333344445555666677778888", "9504"), // 旧副本
            ("99998888777766665555444433332222", "42"),   // 目录里没有
        ]);
        let st = install_states(
            &all,
            &local_map(&[
                ("a", "aaaabbbbccccdddd0000000000000000"),
                ("b", "11112222333344445555666677778888"),
            ]),
            Some(&resolved),
        );
        let s = st.get("9504").expect("9504 应有状态");
        assert!(s.installed);
        // 任一副本命中最新 → 不缺更新
        assert!(!s.needs_update);
        assert!(!st.contains_key("42"), "目录里没有的 mod 不产生状态");
    }

    #[test]
    fn install_states_full_mode_outdated() {
        let all = install_state_fixture();
        // 只装了旧副本(哈希 ≠ 最新),反查仍指向 9504 → 需更新
        let resolved = local_map(&[("11112222333344445555666677778888", "9504")]);
        let st = install_states(
            &all,
            &local_map(&[("b", "11112222333344445555666677778888")]),
            Some(&resolved),
        );
        let s = st.get("9504").expect("9504 应有状态");
        assert!(s.installed);
        assert!(s.needs_update);
    }

    /// 降级模式(服务端没应答):只有命中最新文件才标已安装,过期安装不误标。
    #[test]
    fn install_states_degraded_mode() {
        let all = install_state_fixture();
        let local = local_map(&[
            ("a", "aaaabbbbccccdddd0000000000000000"), // 命中最新
            ("b", "11112222333344445555666677778888"), // 旧副本,无法归属
        ]);
        let st = install_states(&all, &local, None);
        assert_eq!(
            st.get("9504"),
            Some(&ModInstallState {
                installed: true,
                needs_update: false,
                local_stem: Some("a".into()),
            })
        );
    }

    /// 服务端最新文件哈希为空时不判需更新。
    #[test]
    fn install_states_empty_latest_hash_is_up_to_date() {
        let mut all = install_state_fixture();
        if let Some(f) = all[0].downloads.first_mut() {
            f.hash = String::new();
        }
        let resolved = local_map(&[("11112222333344445555666677778888", "9504")]);
        let st = install_states(
            &all,
            &local_map(&[("b", "11112222333344445555666677778888")]),
            Some(&resolved),
        );
        assert_eq!(
            st.get("9504"),
            Some(&ModInstallState {
                installed: true,
                needs_update: false,
                local_stem: Some("b".into()),
            })
        );
    }

    /// 需更新状态带 local_stem(「更新」按钮定位旧副本用)。
    #[test]
    fn install_states_outdated_carries_local_stem() {
        let all = install_state_fixture();
        let resolved = local_map(&[("11112222333344445555666677778888", "9504")]);
        let st = install_states(
            &all,
            &local_map(&[("old_copy", "11112222333344445555666677778888")]),
            Some(&resolved),
        );
        let s = st.get("9504").expect("9504 应有状态");
        assert!(s.installed && s.needs_update);
        assert_eq!(s.local_stem.as_deref(), Some("old_copy"));
    }

    /// 真网冒烟:两个实证哈希应解析到 223/11904(算法实证记录见 mods::content_hash)。
    #[test]
    #[ignore = "network: manual smoke against the live Trovesaurus API"]
    fn resolve_hashes_smoke() {
        let resolved = resolve_hashes(&[
            "8cbc4019d3ffb58649fc455175baf765".into(),
            "28b551bf836d298ea0086a782718b278".into(),
        ])
        .expect("服务端应答");
        assert_eq!(
            resolved
                .get("8cbc4019d3ffb58649fc455175baf765")
                .map(String::as_str),
            Some("223")
        );
        assert_eq!(
            resolved
                .get("28b551bf836d298ea0086a782718b278")
                .map(String::as_str),
            Some("11904")
        );
    }

    #[test]
    fn cache_roundtrips_atomically_named_file() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-modcatalog-{}-{}",
            std::process::id(),
            now_ts()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = write_cache(&dir, CACHE_ALL, b"{\"ok\":1}").unwrap();
        assert!(ts > 0);
        let (bytes, read_ts) = read_cache(&dir, CACHE_ALL).expect("cache");
        assert_eq!(bytes, b"{\"ok\":1}");
        assert!(read_ts > 0);
        assert!(cache_age(read_ts).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缓存首屏：只读盘、永不联网；热门用缓存联表，缺失则空。
    #[test]
    fn cached_from_dir_reads_disk_without_network() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-modcatalog-cached-{}-{}",
            std::process::id(),
            now_ts()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        write_cache(&dir, CACHE_ALL, ALL_JSON_FOR_CACHE.as_bytes()).unwrap();
        write_cache(&dir, CACHE_HOT, HOT_JSON_FOR_CACHE.as_bytes()).unwrap();
        let data = cached_from_dir(&dir).expect("cached data");
        assert!(data.from_cache);
        assert_eq!(data.all.len(), 2);
        assert_eq!(data.all[0].id, "9504", "按总下载量降序");
        assert_eq!(data.hot.len(), 1);
        assert_eq!(data.hot[0].hot_downloads, Some(68));
        assert!(data.all_fetched_at > 0);
        assert!(data.hot_fetched_at > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_from_dir_missing_or_corrupt_returns_none() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-modcatalog-badcache-{}-{}",
            std::process::id(),
            now_ts()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(cached_from_dir(&dir).is_none());
        write_cache(&dir, CACHE_ALL, b"not json").unwrap();
        assert!(cached_from_dir(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 热门就地合并：旧标注全部清空（含下榜项），新引用按 modid 标注。
    #[test]
    fn apply_hot_refs_clears_stale_and_merges() {
        let mut all = parse_all(ALL_JSON_FOR_CACHE.as_bytes()).unwrap();
        all[0].hot_downloads = Some(1);
        all[0].hot_file_id = Some("old".into());
        all[1].hot_downloads = Some(2);
        all[1].hot_file_id = Some("old2".into());
        let refs = parse_hot_refs(HOT_JSON_FOR_CACHE.as_bytes()).unwrap();
        apply_hot_refs(&mut all, &refs);
        assert_eq!(all[0].hot_downloads, Some(68));
        assert_eq!(all[0].hot_file_id.as_deref(), Some("99999"));
        assert_eq!(all[1].hot_downloads, None);
        assert_eq!(all[1].hot_file_id, None);
    }

    #[test]
    fn apply_hot_refs_ignores_unknown_mod_ids() {
        let mut all = parse_all(ALL_JSON_FOR_CACHE.as_bytes()).unwrap();
        let refs = vec![HotRef {
            modfile_id: "1".into(),
            modid: "does-not-exist".into(),
            downloads: "5".into(),
        }];
        apply_hot_refs(&mut all, &refs);
        assert!(all.iter().all(|m| m.hot_downloads.is_none()));
    }

    #[test]
    fn cache_freshness_respects_ttl() {
        assert!(cache_is_fresh(now_ts()));
        assert!(!cache_is_fresh(now_ts() - CACHE_TTL.as_secs() as i64 - 1));
        assert!(!cache_is_fresh(0));
    }

    const ALL_JSON_FOR_CACHE: &str = r#"[
        {"id":"9504","name":"Minimap","type":"GUI","date":"1665307230",
         "totaldownloads":"37570","image":"https://trovesaurus.com/a.jpeg",
         "obsolete":"0","author":{"ID":"1","Username":"Someone"},
         "downloads":[{"modid":"9504","fileid":"12106","version":"1.5.1",
                       "date":"1665307230","downloads":"37570","changes":"Fixed",
                       "format":"TMOD","hash":"aaaabbbbccccdddd0000000000000000"}]},
        {"id":"42","name":"Other","type":"Mounts","date":"1665307000",
         "totaldownloads":"10","obsolete":"0","downloads":[]}
    ]"#;
    const HOT_JSON_FOR_CACHE: &str = r#"[{"modfile_id":"99999","modid":"9504","downloads":"68"}]"#;

    #[test]
    #[ignore = "network: manual smoke against the live Trovesaurus API"]
    fn fetches_real_catalog() {
        let (all, hot) = fetch_catalog().expect("fetch catalog");
        assert!(all.len() > 1000, "all={}", all.len());
        assert!(!hot.is_empty(), "hot is empty");
        assert!(all.iter().any(|m| !m.name.is_empty()));
        assert!(hot.iter().all(|m| m.hot_downloads.is_some()));
    }

    #[test]
    #[ignore = "network + cache write: manual smoke for local catalog cache"]
    fn live_catalog_cache_is_used_on_second_load() {
        let t0 = std::time::Instant::now();
        let first = load_catalog(true).expect("first load");
        println!(
            "network load: {} all / {} hot, {:?}, cache={}",
            first.all.len(),
            first.hot.len(),
            t0.elapsed(),
            first.from_cache
        );
        let t1 = std::time::Instant::now();
        let second = load_catalog(false).expect("cached load");
        println!(
            "cached load: {} all / {} hot, {:?}, cache={}",
            second.all.len(),
            second.hot.len(),
            t1.elapsed(),
            second.from_cache
        );
        assert_eq!(first.all.len(), second.all.len());
        assert!(second.from_cache);
    }

    #[test]
    #[ignore = "network + temp files: manual smoke for download → import"]
    fn downloads_hot_mod_and_imports_into_temp_game_dir() {
        let (all, hot) = fetch_catalog().expect("fetch catalog");
        let item = hot
            .iter()
            .find(|m| m.id == "9504")
            .or_else(|| hot.first())
            .expect("hot mod");
        let file = item.selected_file().expect("selected file");
        let tmp = download_to_temp(&item.id, file).expect("download");
        assert!(tmp.is_file(), "download missing: {tmp:?}");

        let game_dir = std::env::temp_dir().join(format!(
            "trovepal-modimport-{}-{}",
            std::process::id(),
            now_ts()
        ));
        std::fs::create_dir_all(game_dir.join("mods")).unwrap();
        let res = crate::modimport::import_path(game_dir.to_str().unwrap(), &tmp);
        let _ = std::fs::remove_file(&tmp);
        let imported = res.expect("import");
        println!(
            "imported={:?} errors={:?}",
            imported.imported, imported.errors
        );
        assert!(!imported.imported.is_empty(), "nothing imported");
        assert!(
            game_dir.join("mods").read_dir().unwrap().next().is_some(),
            "mods dir empty"
        );
        let _ = std::fs::remove_dir_all(&game_dir);
        assert!(!all.is_empty());
    }

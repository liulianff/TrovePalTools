    use super::*;

    #[test]
    fn parses_dynamic_7023_error_codes() {
        crate::i18n::set_language(crate::i18n::BASE_LANG);
        let sample = "\
Event[0]:
  Event ID: 7023
  Description: XIGNCODE3 for Trove_GL 服务因下列错误而停止: %%3759738912
Event[1]:
  Event ID: 7023
  Description: Some other service failed: %%1234
Event[2]:
  Event ID: 7023
  Description: xldr_trove_gl stopped with 0xE0191020
Event[3]:
  Event ID: 7023
  Description: xldr_trove_gl stopped with %%1053
";
        let codes = extract_xldr_7023_codes(sample);
        assert_eq!(codes.len(), 3);
        assert_eq!(codes[0], "0xE0191020 (3759738912)");
        assert_eq!(codes[1], "0xE0191020 (3759738912)");
        assert_eq!(codes[2], "0x0000041D (1053)");
        assert_eq!(
            format_code_counts(&codes),
            "0xE0191020 (3759738912) ×2、0x0000041D (1053)"
        );
    }

    #[test]
    fn parses_app_1000_crash_events() {
        crate::i18n::set_language(crate::i18n::BASE_LANG);
        let sample = "\
Event[0]:
  Event ID: 1000
  Description: 错误应用程序名称: Trove_x64.exe，版本: 0.0.0.0
错误模块名称: ntdll.dll, 版本: 10.0.26100.1
异常代码: 0xc000007b
Event[1]:
  Event ID: 1000
  Description: Faulting application name: notepad.exe, version: 1.0
Faulting module name: foo.dll, version: 1.0
Exception code: 0xc0000005
";
        let crashes = extract_app_1000_crashes(sample);
        assert_eq!(crashes.len(), 1);
        assert!(crashes[0].contains("Trove_x64.exe"));
        assert!(crashes[0].contains("ntdll.dll"));
        assert!(crashes[0].contains("0xc000007b"));
    }

    #[test]
    fn matches_known_conflict_drivers_case_insensitive() {
        crate::i18n::set_language(crate::i18n::BASE_LANG);
        let sc = "\
SERVICE_NAME: ace-boot
        TYPE               : 1  KERNEL_DRIVER
SERVICE_NAME: RTCore64
        TYPE               : 1  KERNEL_DRIVER
SERVICE_NAME: SomeBenignDriver
        TYPE               : 1  KERNEL_DRIVER
";
        let found = match_conflict_drivers(sc);
        assert_eq!(found.len(), 2);
        assert!(found[0].starts_with("ACE-BOOT"));
        assert!(found[1].starts_with("RTCore64"));
    }

    #[test]
    fn formats_report_text() {
        crate::i18n::set_language(crate::i18n::BASE_LANG);
        let r = LaunchDiagReport {
            generated_at: "2026-12-27 17:50:00".into(),
            game_dir: r"D:\Game\Trove\Live".into(),
            glyph_root: Some(r"D:\Game\Trove".into()),
            items: vec![LaunchCheckItem {
                id: "xigncode_event".into(),
                title: "系统日志 0xE0191020 检测".into(),
                status: LaunchCheckStatus::Fail,
                detail: "捕获 3 次".into(),
                hint: Some("排查冲突驱动".into()),
            }],
            conflict_drivers: Vec::new(),
        };
        assert!(r.has_fail());
        let txt = r.to_report_text();
        assert!(txt.contains("[FAIL] 系统日志 0xE0191020 检测：捕获 3 次"));
        assert!(txt.contains("建议：排查冲突驱动"));
    }

    #[test]
    fn parses_xml_7023_error_codes() {
        let sample = "\
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Service Control Manager' Guid='{555908d1-a6d7-4695-8e1e-26931d2012f4}'/><EventID>7023</EventID><Keywords>0x8080000000000000</Keywords></System><EventData><Data Name='param1'>Downloaded Maps Manager</Data><Data Name='param2'>%%50</Data></EventData></Event>
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Service Control Manager' Guid='{555908d1-a6d7-4695-8e1e-26931d2012f4}'/><EventID>7023</EventID><Keywords>0x8080000000000000</Keywords></System><EventData><Data Name='param1'>XIGNCODE3 for Trove_GL</Data><Data Name='param2'>%%3759738912</Data></EventData></Event>
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Service Control Manager'/><EventID>7023</EventID></System><EventData><Data Name=\"param1\">xldr_trove_gl</Data><Data Name=\"param2\">0xE0191020</Data></EventData></Event>
";
        let codes = extract_xldr_7023_codes(sample);
        assert_eq!(codes.len(), 2);
        assert_eq!(codes[0], "0xE0191020 (3759738912)");
        assert_eq!(codes[1], "0xE0191020 (3759738912)");
    }

    #[test]
    fn driver_whitelist_rejects_unknown_services() {
        assert_eq!(
            canonical_conflict_driver("ace-boot").map(|s| s.name),
            Some("ACE-BOOT")
        );
        assert!(canonical_conflict_driver("Winmgmt").is_none());
        assert!(canonical_conflict_driver("xldr_trove_gl").is_none());
        assert!(canonical_conflict_driver("").is_none());
    }

    #[test]
    fn parses_driver_helper_args_safely() {
        let s = |vals: &[&str]| vals.iter().map(|v| v.to_string()).collect::<Vec<_>>();

        let dis = parse_driver_helper_args_from(&s(&[
            "--driver-helper",
            "disable",
            r"C:\backups",
            r"C:\out.json",
            "ace-boot,MessageTransfer,ACE-BOOT",
        ]))
        .expect("valid disable args");
        assert_eq!(dis.action, DriverHelperAction::Disable);
        assert_eq!(dis.names, vec!["ACE-BOOT", "MessageTransfer"]);

        let res_all = parse_driver_helper_args_from(&s(&[
            "--driver-helper",
            "restore",
            r"C:\backups",
            r"C:\out.json",
            "*",
        ]))
        .expect("valid restore-all args");
        assert_eq!(res_all.action, DriverHelperAction::Restore);
        assert!(res_all.names.is_empty());

        // Reject '*' on disable
        assert!(parse_driver_helper_args_from(&s(&[
            "--driver-helper",
            "disable",
            r"C:\backups",
            r"C:\out.json",
            "*",
        ]))
        .is_none());

        // Reject non-whitelisted driver
        assert!(parse_driver_helper_args_from(&s(&[
            "--driver-helper",
            "disable",
            r"C:\backups",
            r"C:\out.json",
            "Winmgmt",
        ]))
        .is_none());
    }

    #[test]
    fn backup_store_preserves_original_start_and_restores() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-driver-backup-test-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = load_backup_store(&dir);
        assert!(store.entries.is_empty());

        record_backup_entry(
            &mut store,
            DriverBackupEntry {
                name: "ACE-BOOT".into(),
                label: "腾讯 ACE 反作弊".into(),
                side_effect: "side".into(),
                original_start: 1,
                disabled_at: "2027-01-01 12:00:00".into(),
                reg_backup: None,
            },
        );
        // Re-recording the same driver must NOT overwrite original_start.
        record_backup_entry(
            &mut store,
            DriverBackupEntry {
                name: "ace-boot".into(),
                label: "腾讯 ACE 反作弊".into(),
                side_effect: "side".into(),
                original_start: 4,
                disabled_at: "2027-01-01 12:05:00".into(),
                reg_backup: None,
            },
        );
        save_backup_store(&dir, &store).expect("save backup");

        let mut loaded = load_backup_store(&dir);
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].original_start, 1);

        let removed = remove_backup_entry(&mut loaded, "ACE-BOOT");
        assert!(removed.is_some());
        assert!(loaded.entries.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn sim_driver_disable_and_restore_full_lifecycle() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-driver-sim-test-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);

        // 1. 初始化默认 3 个模拟运行驱动（对应故障报告）
        let init = load_or_init_sim_state(&dir);
        assert_eq!(init.entries.len(), 3);
        assert!(init.entries.iter().all(|e| e.running));

        // 2. 单独停用 ACE-BOOT（大小写不敏感）
        let r1 = sim_disable_drivers(&["ace-boot".into()], &dir);
        assert!(r1.ok);
        assert!(!r1.needs_reboot);
        assert!(dir.join("ACE-BOOT.reg").is_file());
        let b1 = load_backup_store(&dir);
        assert_eq!(b1.entries.len(), 1);
        assert_eq!(b1.entries[0].name, "ACE-BOOT");
        assert_eq!(b1.entries[0].original_start, 1);
        let s1 = load_or_init_sim_state(&dir);
        assert!(s1.entries.iter().any(|e| e.name == "ACE-BOOT" && !e.running && e.start == 4));
        assert!(s1.entries.iter().any(|e| e.name == "MessageTransfer" && e.running && e.start == 2));

        // 3. 批量停用剩余两个
        let r2 = sim_disable_drivers(&["MessageTransfer".into(), "mxnetfilter".into()], &dir);
        assert!(r2.ok);
        let b2 = load_backup_store(&dir);
        assert_eq!(b2.entries.len(), 3);
        let s2 = load_or_init_sim_state(&dir);
        assert!(s2.entries.iter().all(|e| !e.running && e.start == 4));

        // 4. 单独恢复 MessageTransfer
        let r3 = sim_restore_drivers(&["MessageTransfer".into()], &dir);
        assert!(r3.ok);
        assert!(r3.needs_reboot);
        let b3 = load_backup_store(&dir);
        assert_eq!(b3.entries.len(), 2);
        let s3 = load_or_init_sim_state(&dir);
        assert!(s3.entries.iter().any(|e| e.name == "MessageTransfer" && e.running && e.start == 2));

        // 5. 一键全部恢复剩余 2 个
        let r4 = sim_restore_drivers(&[], &dir);
        assert!(r4.ok);
        assert!(load_backup_store(&dir).entries.is_empty());
        let s4 = load_or_init_sim_state(&dir);
        assert!(s4.entries.iter().any(|e| e.name == "ACE-BOOT" && e.running && e.start == 1));
        assert!(s4.entries.iter().any(|e| e.name == "MessageTransfer" && e.running && e.start == 2));
        assert!(s4.entries.iter().any(|e| e.name == "mxnetfilter" && e.running && e.start == 1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "reads real local sc query output"]
    fn real_host_conflict_driver_check_succeeds() {
        let (item, _drivers) = check_conflict_drivers();
        assert_ne!(
            item.status,
            LaunchCheckStatus::Warn,
            "unexpected warn on real host: {}",
            item.detail
        );
    }

    #[test]
    fn parses_driver_helper_args_with_lang() {
        let s = |vals: &[&str]| vals.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        let parsed = parse_driver_helper_args_from(&s(&[
            "--driver-helper",
            "disable",
            r"C:\backups",
            r"C:\out.json",
            "ACE-BOOT",
            "en",
        ]))
        .expect("valid 6-arg helper args");
        assert_eq!(parsed.lang, "en");
        assert_eq!(parsed.names, vec!["ACE-BOOT"]);

        let legacy = parse_driver_helper_args_from(&s(&[
            "--driver-helper",
            "restore",
            r"C:\backups",
            r"C:\out.json",
            "*",
        ]))
        .expect("valid 5-arg legacy helper args");
        assert_eq!(legacy.lang, crate::i18n::BASE_LANG);
    }

    #[test]
    fn launch_diag_en_locale_has_no_cjk() {
        let raw = include_str!("../../../locales/en.json");
        let map: std::collections::HashMap<String, String> =
            serde_json::from_str(raw).expect("valid en.json");
        let offenders: Vec<&str> = map
            .iter()
            .filter(|(k, v)| {
                k.starts_with("launch.diag.")
                    && v.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
            })
            .map(|(k, _)| k.as_str())
            .collect();
        assert!(
            offenders.is_empty(),
            "en.json launch.diag.* keys contain CJK: {offenders:?}"
        );
    }

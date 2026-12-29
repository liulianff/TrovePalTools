    use super::*;

    #[test]
    fn period_floor_is_one_hour() {
        assert_eq!(effective_period(0), Duration::from_secs(3600));
        assert_eq!(effective_period(59_999), Duration::from_secs(3600));
        assert_eq!(effective_period(60_000), Duration::from_secs(60));
        assert_eq!(effective_period(1_800_000), Duration::from_secs(1800));
    }

    #[test]
    fn parses_only_valid_stamps() {
        assert!(elapsed_since_stamp("").is_none());
        assert!(elapsed_since_stamp("not a stamp").is_none());
        assert!(elapsed_since_stamp(&config::now_stamp()).is_some());
        assert!(elapsed_since_stamp("2000-01-01 00:00:00").is_some());
        // 时钟回拨/未来时间按"没有有效记录"处理
        assert!(elapsed_since_stamp("2999-01-01 00:00:00").is_none());
    }

    #[test]
    fn jitter_stays_within_ten_percent() {
        let base = Duration::from_secs(3600);
        for _ in 0..200 {
            let d = jittered(base).as_secs();
            assert!((3240..=3960).contains(&d), "jittered={d}");
        }
    }

    #[test]
    fn due_without_history_or_after_wait() {
        let hour = Duration::from_secs(3600);
        assert!(is_due(None, hour));
        assert!(!is_due(Some(Duration::from_secs(3599)), hour));
        assert!(is_due(Some(hour), hour));
        assert!(is_due(Some(Duration::from_secs(7200)), hour));
    }

    #[test]
    fn installed_language_presence_check() {
        let root = std::env::temp_dir().join(format!("trovepal-lang-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let lang_dir = root.join("languages").join("zh-Hans");
        std::fs::create_dir_all(&root.join("languages").join("zh")).unwrap();
        let root_str = root.to_string_lossy();

        // 游戏目录未解析时不阻断判定
        assert!(has_installed_language("", "zh-Hans"));
        // 仅有游戏自带 zh，缺失 zh-Hans
        assert!(!has_installed_language(&root_str, "zh-Hans"));
        // 空的 zh-Hans 目录也不算已安装
        std::fs::create_dir_all(&lang_dir).unwrap();
        assert!(!has_installed_language(&root_str, "zh-Hans"));
        // 含文件后视为存在
        std::fs::write(lang_dir.join("dummy.tfa"), b"ok").unwrap();
        assert!(has_installed_language(&root_str, "zh-Hans"));

        let _ = std::fs::remove_dir_all(&root);
    }

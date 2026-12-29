    use super::*;

    #[test]
    fn filters_etw_csv_lines_for_xigncode_and_trove() {
        let csv = "\
Event Name, Type, Event ID, Process ID, User Data
Microsoft-Windows-Kernel-File, Create, 12, 0x00001000, C:\\Windows\\System32\\notepad.exe
Microsoft-Windows-Kernel-File, Create, 12, 0x00000010, C:\\Program Files\\Common Files\\Wellbia.com\\xldr_trove_gl.exe
Microsoft-Windows-Kernel-Registry, OpenKey, 1, 0x00000020, HKLM\\SYSTEM\\CurrentControlSet\\Services\\xhunter1
Microsoft-Windows-Kernel-Process, win:Start, 1, 0x00000100, D:\\Game\\Trove_x64.exe
";
        let (total, matched, lines) = filter_etw_csv_lines(csv, 2);
        assert_eq!(total, 4);
        assert_eq!(matched, 3);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("[注册表/OpenKey] PID=32"));
        assert!(lines[0].contains("xhunter1"));
        assert!(lines[1].contains("[进程启动] PID=256"));
        assert!(lines[1].contains("Trove_x64.exe"));
    }

    #[test]
    fn parses_dynamic_7023_error_codes() {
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
        };
        assert!(r.has_fail());
        let txt = r.to_report_text();
        assert!(txt.contains("[FAIL] 系统日志 0xE0191020 检测：捕获 3 次"));
        assert!(txt.contains("建议：排查冲突驱动"));
    }

//! Per-session zero-capability AppContainer. Bind the job at process creation,
//! before the first instruction runs. No unrestricted fallback.
use std::{
    ffi::OsStr,
    fs, io,
    mem::{size_of, size_of_val, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, Isolation::*, *},
    System::{JobObjects::*, Threading::*},
};
fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn ok(value: i32) -> io::Result<()> {
    if value == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn check(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
struct Sid(PSID);
impl Drop for Sid {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.0);
        }
    }
}
struct Attr(LPPROC_THREAD_ATTRIBUTE_LIST);
impl Drop for Attr {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.0) }
    }
}
impl Attr {
    unsafe fn set<T>(&self, key: u32, value: &T) -> io::Result<()> {
        ok(UpdateProcThreadAttribute(
            self.0,
            0,
            key as usize,
            std::ptr::from_ref(value).cast(),
            size_of_val(value),
            null_mut(),
            null(),
        ))
    }
}
fn grant_read(path: &Path, sid: &Sid) -> io::Result<()> {
    unsafe {
        let name = wide(path);
        let mut old = null_mut();
        let mut sd = null_mut();
        check(GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut sd,
        ))?;
        let mut acl = null_mut();
        let mut grant: EXPLICIT_ACCESS_W = zeroed();
        grant.grfAccessPermissions = 0x1200a9; // FILE_GENERIC_READ | FILE_GENERIC_EXECUTE
        grant.grfAccessMode = GRANT_ACCESS;
        grant.grfInheritance = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
        grant.Trustee.TrusteeForm = TRUSTEE_IS_SID;
        grant.Trustee.ptstrName = sid.0.cast();
        let status = SetEntriesInAclW(1, &grant, old, &mut acl);
        LocalFree(sd);
        check(status)?;
        let status = SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        );
        LocalFree(acl.cast());
        check(status)
    }
}
struct Stage(PathBuf, Option<Vec<u16>>);
impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(n) = &self.1 {
            unsafe {
                DeleteAppContainerProfile(n.as_ptr());
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
    _stage: Stage,
    pub input: Option<io::PipeWriter>,
    pub output: Option<io::PipeReader>,
}
impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 1);
            WaitForSingleObject(self.process.as_raw_handle(), 2000);
        }
    }
}
impl Child {
    pub fn poll(&self) -> io::Result<Option<u32>> {
        unsafe {
            let h = self.process.as_raw_handle();
            match WaitForSingleObject(h, 0) {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    ok(GetExitCodeProcess(h, &mut code))?;
                    Ok(Some(code))
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
    pub fn watchdog(&self, last: Instant, limit: Duration) -> io::Result<()> {
        if last.elapsed() >= limit {
            unsafe {
                ok(TerminateJobObject(self.job.as_raw_handle(), 1460))?;
            }
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "SWF worker timeout",
            ));
        }
        Ok(())
    }
}
pub const LIMIT: usize = 512 * 1024 * 1024;
pub fn restricted() -> bool {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut flag = 0u32;
        let mut len = 0;
        let mut caps: TOKEN_GROUPS = zeroed();
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenCapabilities,
            (&raw mut caps).cast(),
            size_of_val(&caps) as u32,
            &mut len,
        ) == 0
            || caps.GroupCount != 0
        {
            return false;
        }
        let mut job: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        GetTokenInformation(
            token.as_raw_handle(),
            TokenIsAppContainer,
            (&raw mut flag).cast(),
            4,
            &mut len,
        ) != 0
            && flag == 1
            && QueryInformationJobObject(
                null_mut(),
                JobObjectExtendedLimitInformation,
                (&raw mut job).cast(),
                size_of_val(&job) as u32,
                null_mut(),
            ) != 0
            && job.BasicLimitInformation.ActiveProcessLimit == 1
            && job.ProcessMemoryLimit == LIMIT
            && job.JobMemoryLimit == LIMIT
            && job.BasicLimitInformation.LimitFlags & FLAGS == FLAGS
    }
}
const FLAGS: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
    | JOB_OBJECT_LIMIT_PROCESS_MEMORY
    | JOB_OBJECT_LIMIT_JOB_MEMORY;
fn spawn(args: &str, prepare: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<Child> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = format!(
        "TrovePal.Preview.{}.{}.{}",
        std::process::id(),
        stamp,
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    let dir = std::env::temp_dir().join(&name);
    fs::create_dir(&dir)?;
    let mut stage = Stage(dir, None);
    let exe = stage.0.join("worker.exe");
    unsafe {
        let mut ptr = null_mut();
        let n = wide(&name);
        let hr = CreateAppContainerProfile(n.as_ptr(), n.as_ptr(), n.as_ptr(), null(), 0, &mut ptr);
        if hr < 0 {
            return Err(io::Error::from_raw_os_error(hr));
        }
        stage.1 = Some(n);
        let sid = Sid(ptr);
        grant_read(&stage.0, &sid)?;
        fs::copy(std::env::current_exe()?, &exe)?;
        prepare(&stage.0)?;
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        limits.BasicLimitInformation.LimitFlags = FLAGS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = LIMIT;
        limits.JobMemoryLimit = LIMIT;
        ok(SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        let (read, input) = io::pipe()?;
        let (output, write) = io::pipe()?;
        let handles = [read.as_raw_handle(), write.as_raw_handle()];
        for h in handles {
            ok(SetHandleInformation(
                h,
                HANDLE_FLAG_INHERIT,
                HANDLE_FLAG_INHERIT,
            ))?;
        }
        let mut caps: SECURITY_CAPABILITIES = zeroed();
        caps.AppContainerSid = sid.0;
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 3, 0, &mut bytes);
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        ok(InitializeProcThreadAttributeList(list, 3, 0, &mut bytes))?;
        let attrs = Attr(list);
        attrs.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &caps)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &raw)?;
        let mut si: STARTUPINFOEXW = zeroed();
        si.StartupInfo.cb = size_of_val(&si) as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = handles[0];
        si.StartupInfo.hStdOutput = handles[1];
        si.StartupInfo.hStdError = null_mut();
        si.lpAttributeList = list;
        let mut pi: PROCESS_INFORMATION = zeroed();
        let mut env = Vec::new();
        for key in [
            "APPDATA",
            "LOCALAPPDATA",
            "SystemDrive",
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "windir",
        ] {
            if let Ok(val) = std::env::var(key) {
                env.extend(wide(format!("{key}={val}")));
            }
        }
        env.push(0);
        let mut cmd = wide(format!("worker.exe {args}"));
        ok(CreateProcessW(
            wide(exe).as_ptr(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            env.as_ptr().cast(),
            wide(&stage.0).as_ptr(),
            &si.StartupInfo,
            &mut pi,
        ))?;
        CloseHandle(pi.hThread);
        Ok(Child {
            process: OwnedHandle::from_raw_handle(pi.hProcess),
            job,
            _stage: stage,
            input: Some(input),
            output: Some(output),
        })
    }
}

#[doc(hidden)]
pub fn probe() -> io::Result<()> {
    use std::io::{BufRead, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::thread::sleep;
    if std::env::args().nth(1).as_deref() == Some("--boundary-child") {
        let mut path = String::new();
        io::stdin().read_line(&mut path)?;
        let addr: SocketAddr = std::env::args().nth(2).unwrap().parse().unwrap();
        let network = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
            .err()
            .map(|e| e.kind());
        let udp = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let _ = udp.send_to(b"local-test", addr);
        let path = path.trim();
        let protected =
            fs::read(path).is_err() && fs::OpenOptions::new().write(true).open(path).is_err();
        let readonly = fs::read("fixture")? == b"ok" && fs::write("test.tmp", b"x").is_err();
        let memory = unsafe {
            use windows_sys::Win32::System::Memory::*;
            VirtualAlloc(
                null(),
                LIMIT + 4096,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
            .is_null()
        };
        let tree = std::process::Command::new(std::env::current_exe()?)
            .arg("--noop")
            .spawn()
            .is_err();
        println!("restricted={} file={protected} readonly={readonly} network={network:?} memory={memory} tree={tree}",restricted());
        io::stdout().flush()?;
        sleep(Duration::from_secs(60));
        return Ok(());
    }
    let listen = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = listen.local_addr()?;
    let udp = std::net::UdpSocket::bind(addr)?;
    udp.set_read_timeout(Some(Duration::from_millis(250)))?;
    let sender = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    sender.send_to(b"ok", addr)?;
    assert_eq!(udp.recv(&mut [0; 8])?, 2);
    TcpStream::connect(addr)?;
    listen.accept()?;
    let mut child = spawn(&format!("--boundary-child {addr}"), |dir| {
        fs::write(dir.join("fixture"), b"ok")
    })?;
    let secret = child._stage.0.with_extension("private");
    fs::File::create_new(&secret)?.write_all(b"test")?;
    writeln!(child.input.take().unwrap(), "{}", secret.display())?;
    let mut out = io::BufReader::new(child.output.take().unwrap());
    let line = std::thread::spawn(move || {
        let mut s = String::new();
        out.read_line(&mut s).map(|_| s)
    });
    let start = Instant::now();
    while !line.is_finished() && start.elapsed() < Duration::from_secs(8) {
        sleep(Duration::from_millis(20))
    }
    fs::remove_file(secret)?;
    let result = child.poll()?;
    println!("status={result:?}");
    if !line.is_finished() {
        return Err(io::Error::other("no probe reply"));
    }
    let msg = line.join().unwrap()?;
    println!("{msg}");
    assert!(matches!(
        udp.recv(&mut [0; 32]).unwrap_err().kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ));
    println!("UDP blocked");
    listen.set_nonblocking(true)?;
    assert_eq!(
        listen.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(["TimedOut","PermissionDenied"].iter().any(|reason|msg.trim()==format!("restricted=true file=true readonly=true network=Some({reason}) memory=true tree=true")));
    assert!(result.is_none());
    assert_eq!(
        child
            .watchdog(start, Duration::from_millis(10))
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    for _ in 0..100 {
        if let Some(code) = child.poll()? {
            assert_eq!(code, 1460);
            println!("PASS timeout");
            return Ok(());
        }
        sleep(Duration::from_millis(10));
    }
    Err(io::Error::other("failed to terminate"))
}

/// Only fixed scene names enter the command line. Paths and SWF names never do.
pub fn launch(
    dir: &Path,
    scene: &str,
    size: usize,
    chinese: bool,
    textures: Option<&Path>,
) -> io::Result<Child> {
    launch_with_icons(dir, scene, size, chinese, textures, false)
}
pub fn launch_with_icons(
    dir: &Path,
    scene: &str,
    size: usize,
    chinese: bool,
    textures: Option<&Path>,
    stage_icons: bool,
) -> io::Result<Child> {
    launch_timed_inner(dir, scene, size, chinese, textures, 0, stage_icons)
}
#[doc(hidden)]
pub fn launch_timed(
    dir: &Path,
    scene: &str,
    size: usize,
    chinese: bool,
    textures: Option<&Path>,
    seconds: u64,
) -> io::Result<Child> {
    launch_timed_inner(dir, scene, size, chinese, textures, seconds, false)
}
fn launch_timed_inner(
    dir: &Path,
    scene: &str,
    size: usize,
    chinese: bool,
    textures: Option<&Path>,
    seconds: u64,
    stage_icons: bool,
) -> io::Result<Child> {
    use super::embedded;
    if !embedded::valid_scene(scene) || !(8..=embedded::MAX_MOVIE).contains(&size) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (text, locale) = embedded::dictionary(dir, chinese)?;
    let mode = if textures.is_some() {
        "textures"
    } else {
        "original"
    };
    spawn(
        &format!("--iggy-worker {scene} {seconds} default panel isolated {locale} {mode} {size}"),
        |stage| {
            fs::copy(dir.join("iggy_w64.dll"), stage.join("iggy_w64.dll"))?;
            embedded::verify_dll(stage)?;
            fs::write(stage.join("shared.bin"), embedded::shared(dir)?)?;
            fs::write(stage.join("text.tsv"), text)?;
            if stage_icons {
                if let Err(e) = embedded::item_icons::stage(dir, stage) {
                    eprintln!("Local icon staging: {e}");
                }
            }
            // Runtime sceneEvents can reference item names even on movies without icons.
            if let Err(e) = embedded::stage_item_locale(dir, stage, locale) {
                eprintln!("Local item locale staging: {e}");
            }
            if let Some(root) = textures {
                let dest = stage.join("textures");
                fs::create_dir(&dest)?;
                let mut budget = 64u64 << 20;
                for item in fs::read_dir(root)? {
                    let item = item?;
                    let name = item.file_name();
                    let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".png")) else {
                        continue;
                    };
                    if id.len() != 64
                        || !id.bytes().all(|b| b.is_ascii_hexdigit())
                        || !item.file_type()?.is_file()
                    {
                        continue;
                    }
                    budget = budget
                        .checked_sub(item.metadata()?.len())
                        .ok_or(io::Error::other("texture limit"))?;
                    fs::copy(item.path(), dest.join(name))?;
                }
            }
            Ok(())
        },
    )
}

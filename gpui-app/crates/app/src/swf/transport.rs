//! The controller, writer and reader belong to one document generation.
//! Dropping Connection requests orderly shutdown, with a bounded kill fallback.
use super::*;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Mutex,
    },
    thread,
};
pub(super) fn trace(event: &str, number: u64) {
    #[cfg(debug_assertions)]
    {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *ENABLED.get_or_init(|| std::env::var_os("TROVEPAL_SWF_PERF").is_some()) {
            eprintln!(
                "SWFSTAT {event} {} {number}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros()
            );
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = (event, number);
}
pub(super) struct Frame {
    pub session: u64,
    pub number: u64,
    pub data: image::RgbaImage,
}
struct Mailbox {
    latest: Arc<Mutex<Option<Frame>>>,
    wake: async_channel::Sender<()>,
}
pub(super) struct Connection {
    pub messages: Receiver<J>,
    pub frame: Arc<Mutex<Option<Frame>>>,
    pub commands: SyncSender<J>,
    _shutdown: mpsc::Sender<()>,
}
fn read_frames(
    out: impl Read,
    scene: &str,
    size: (u32, u32),
    tx: SyncSender<J>,
    mailbox: Mailbox,
    heartbeat: Arc<Mutex<Instant>>,
    capture: Arc<AtomicBool>,
) -> io::Result<()> {
    let (expected_width, expected_height) = size;
    let mut reader = BufReader::new(out);
    let mut line = String::new();
    let mut snapshot = false;
    let mut saved = String::new();
    loop {
        line.clear();
        if Read::by_ref(&mut reader)
            .take(512 * 1024)
            .read_line(&mut line)?
            == 0
        {
            break;
        }
        if !line.ends_with('\n') {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if line.trim_end() == "@pulse" {
            *heartbeat.lock().unwrap() = Instant::now();
        } else if line.trim_end() == "@shot" {
            snapshot = capture.swap(false, Ordering::AcqRel);
        } else if let Some(payload) = line.strip_prefix("@@") {
            let mut event: J = serde_json::from_str(payload)?;
            if event["event"] == "control" && event["action"] == 4 {
                event["detail"] = json!(std::mem::take(&mut saved));
            }
            if event["event"] != "catalog" && payload.len() > 32768 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let urgent = event["event"] != "trace";
            if tx.send(event).is_err() {
                break;
            }
            if urgent {
                let _ = mailbox.wake.try_send(());
            }
        } else if let Some(header) = line.strip_prefix("@frame ") {
            let values: Vec<_> = header
                .split_whitespace()
                .filter_map(|x| x.parse::<u64>().ok())
                .collect();
            let &[session, number, width, height] = values.as_slice() else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            if (width, height) != (u64::from(expected_width), u64::from(expected_height)) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut data = image::RgbaImage::new(width as u32, height as u32);
            reader.read_exact(data.as_mut())?;
            trace("recv", number);
            if snapshot {
                snapshot = false;
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_nanos();
                saved = format!("{scene}-{stamp}.png");
                let file = fs::File::create_new(output().join(&saved))?;
                let mut image = data.clone();
                for pixel in image.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                image
                    .write_to(&mut io::BufWriter::new(file), image::ImageFormat::Png)
                    .map_err(io::Error::other)?;
            }
            *mailbox.latest.lock().unwrap() = Some(Frame {
                session,
                number,
                data,
            });
            let _ = mailbox.wake.try_send(());
        }
    }
    Ok(())
}
pub(super) fn output() -> PathBuf {
    std::env::temp_dir().join("TrovePalTools").join("SWF")
}
impl Connection {
    pub(super) fn start(
        movie: Movie,
        dir: Option<PathBuf>,
        console: bool,
        chinese: bool,
        textures: bool,
        wake: async_channel::Sender<()>,
    ) -> Self {
        let (tx, messages) = mpsc::sync_channel(512);
        let (commands, input) = mpsc::sync_channel::<J>(256);
        let (shutdown, stop) = mpsc::channel::<()>();
        let frame = Arc::new(Mutex::new(None));
        let mailbox = Mailbox {
            latest: frame.clone(),
            wake,
        };
        thread::spawn(move || {
            let run = || -> io::Result<()> {
                let dir = dir
                    .or_else(|| {
                        trovepal_core::games::gamedir::detect_steam()
                            .or_else(trovepal_core::games::gamedir::detect_glyph)
                            .map(PathBuf::from)
                    })
                    .ok_or_else(|| io::Error::other(t("swf.live.noGame")))?;
                let dir = dir.canonicalize()?;
                iggy_preview::embedded::verify_dll(&dir)?;
                fs::create_dir_all(output().join("textures"))?;
                if stop.try_recv() != Err(mpsc::TryRecvError::Empty) {
                    return Ok(());
                }
                let scene = if console { "console" } else { movie.scene };
                let root = output().join("textures");
                let mut child = iggy_preview::sandbox::launch_with_icons(
                    &dir,
                    scene,
                    movie.bytes.len(),
                    chinese,
                    textures.then_some(root.as_path()),
                    iggy_preview::embedded::uses_item_icons(&movie.bytes),
                )?;
                let mut stdin = child.input.take().unwrap();
                let stdout = child.output.take().unwrap();
                let heartbeat = Arc::new(Mutex::new(Instant::now()));
                let pulse = heartbeat.clone();
                let capture = Arc::new(AtomicBool::new(false));
                let shot = capture.clone();
                thread::spawn(move || -> io::Result<()> {
                    stdin.write_all(&movie.bytes)?;
                    for cmd in input {
                        if cmd["op"] == "capture" {
                            shot.store(true, Ordering::Release);
                        }
                        writeln!(stdin, "{cmd}")?;
                    }
                    writeln!(stdin, "{{\"op\":\"close\"}}")
                });
                let sender = tx.clone();
                let reader = thread::spawn(move || {
                    read_frames(stdout, scene, movie.size, sender, mailbox, pulse, capture)
                });
                while child.poll()?.is_none() {
                    child.watchdog(*heartbeat.lock().unwrap(), Duration::from_secs(15))?;
                    if reader.is_finished()
                        || stop.recv_timeout(Duration::from_millis(40))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        for _ in 0..30 {
                            if child.poll()?.is_some() {
                                break;
                            }
                            thread::sleep(Duration::from_millis(25));
                        }
                        break;
                    }
                }
                let status = child.poll()?;
                drop(child);
                reader
                    .join()
                    .map_err(|_| io::Error::other("SWF reader"))??;
                if status != Some(0) {
                    return Err(io::Error::other(format!("SWF exit {status:?}")));
                }
                Ok(())
            };
            let error = run().err().map(|e| e.to_string());
            let _ = tx.send(json!({"event":"exit","error":error}));
        });
        Self {
            commands,
            messages,
            frame,
            _shutdown: shutdown,
        }
    }
}

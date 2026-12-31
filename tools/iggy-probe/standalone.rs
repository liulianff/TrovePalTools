#[cfg(feature = "embedded")]
mod soak;
fn main() {
    #[cfg(feature = "embedded")]
    match std::env::args().nth(1).as_deref() {
        Some("--boundary-test" | "--boundary-child") => {
            return iggy_preview::sandbox::probe().unwrap()
        }
        Some("--soak") => return soak::run().unwrap(),
        Some("--audit-movie") => return audit_movie().unwrap(),
        Some("--test-movie") => return test_movie(),
        Some("--noop") => return,
        _ => {}
    }
    #[cfg(feature = "embedded")]
    if std::env::args().nth(1).as_deref() == Some("--iggy-worker") {
        return iggy_preview::embedded::run().unwrap();
    }
    iggy_preview::main();
}

#[cfg(feature = "embedded")]
fn test_movie() {
    use std::{
        io::{Read, Write},
        path::Path,
        time::{Duration, Instant},
    };
    let args: Vec<_> = std::env::args().collect();
    let bytes = std::fs::read(&args[4]).unwrap();
    let mut child =
        iggy_preview::sandbox::launch(Path::new(&args[2]), &args[3], bytes.len(), true, None)
            .unwrap();
    let mut stdin = child.input.take().unwrap();
    let mut stdout = child.output.take().unwrap();
    let read = std::thread::spawn(move || {
        let mut out = Vec::new();
        stdout
            .by_ref()
            .take(32 << 20)
            .read_to_end(&mut out)
            .unwrap();
        out
    });
    let mut payload = bytes;
    let config = args
        .get(6)
        .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap())
        .unwrap_or_else(|| serde_json::json!({}));
    payload.extend_from_slice(config.to_string().as_bytes());
    payload.push(b'\n');
    if let Some(cmd) = args.get(5) {
        payload.extend_from_slice(cmd.as_bytes());
        payload.push(b'\n');
    }
    payload.extend_from_slice(b"{\"op\":\"step\"}\n{\"op\":\"close\"}\n");
    let writer = std::thread::spawn(move || stdin.write_all(&payload));
    let start = Instant::now();
    while child.poll().unwrap().is_none() {
        child.watchdog(start, Duration::from_secs(15)).unwrap();
        std::thread::sleep(Duration::from_millis(25))
    }
    let out = read.join().unwrap();
    println!(
        "status={:?} write={:?} bytes={} {:?} {:?}",
        child.poll(),
        writer.join(),
        out.len(),
        String::from_utf8_lossy(&out[..out.len().min(130)]),
        String::from_utf8_lossy(&out[out.len().saturating_sub(140)..])
    );
    assert_eq!(child.poll().unwrap(), Some(0));
    assert!(out.windows(7).any(|w| w == b"@frame "));
    if args.len() > 5 {
        let replies = out
            .split(|b| *b == 10)
            .filter_map(|l| {
                let start = l.windows(3).position(|w| w == b"@@{")?;
                serde_json::from_slice::<serde_json::Value>(&l[start + 2..]).ok()
            })
            .filter(|v| matches!(v["event"].as_str(), Some("reply" | "trace" | "start")));
        let mut count = 0;
        for v in replies {
            println!("@@{v}");
            if v["event"] == "reply" {
                count += 1;
                // Multi-case scripts also verify intentional failures in Python.
                if args.len() < 7 {
                    assert_eq!(v["status"], 0);
                }
            }
        }
        assert!(count > 0);
    }
}

// The parent only relays the sandbox pipe. Frames and reports are decoded outside
// the AppContainer, without granting the worker output directory access.
#[cfg(feature = "embedded")]
fn audit_movie() -> std::io::Result<()> {
    use std::{
        io::{self, Read, Write},
        path::Path,
        time::{Duration, Instant},
    };
    let args: Vec<_> = std::env::args().collect();
    let bytes = std::fs::read(&args[3])?;
    let mut child = iggy_preview::sandbox::launch_with_icons(
        Path::new(&args[2]),
        "custom",
        bytes.len(),
        true,
        None,
        iggy_preview::embedded::uses_item_icons(&bytes),
    )?;
    let mut input = child.input.take().unwrap();
    let output = child.output.take().unwrap();
    let reader =
        std::thread::spawn(move || io::copy(&mut output.take(256 << 20), &mut io::stdout().lock()));
    let writer = std::thread::spawn(move || -> io::Result<()> {
        input.write_all(&bytes)?;
        io::copy(&mut io::stdin().take(1 << 20), &mut input)?;
        input.write_all(b"\n{\"op\":\"close\"}\n")
    });
    let start = Instant::now();
    while child.poll()?.is_none() {
        child.watchdog(start, Duration::from_secs(25))?;
        std::thread::sleep(Duration::from_millis(15));
    }
    let code = child.poll()?.unwrap();
    let count = reader.join().unwrap()?;
    if code != 0 || count >= 256 << 20 {
        return Err(io::Error::other(format!(
            "worker exit {code}, {count} bytes"
        )));
    }
    writer.join().unwrap()
}

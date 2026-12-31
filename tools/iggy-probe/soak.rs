//! End-to-end soak driver. Consume frames continuously without retaining a video.
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
pub fn run() -> io::Result<()> {
    let a: Vec<_> = std::env::args().collect();
    let scene = &a[3];
    let bytes = std::fs::read(&a[4])?;
    let seconds = a[5].parse().map_err(io::Error::other)?;
    let calls: Vec<Value> = serde_json::from_str(&a[6])?;
    let (w, h) = iggy_preview::embedded::movie_size(scene, &bytes);
    let mut child = iggy_preview::sandbox::launch_timed(
        Path::new(&a[2]),
        scene,
        bytes.len(),
        true,
        None,
        seconds,
    )?;
    let mut input = child.input.take().unwrap();
    let mut output = BufReader::new(child.output.take().unwrap());
    let pulse = Arc::new(Mutex::new(Instant::now()));
    let beat = pulse.clone();
    let reader = std::thread::spawn(move || -> io::Result<()> {
        input.write_all(&bytes)?;
        writeln!(input, "{{}}")?;
        let mut line = String::new();
        let mut frame = vec![0u8; (w * h * 4) as usize];
        let (mut sessions, mut frames, mut replies, mut passed) = (0u64, 0usize, 0usize, false);
        let mut current = 0;
        loop {
            line.clear();
            if Read::by_ref(&mut output)
                .take(512 << 10)
                .read_line(&mut line)?
                == 0
            {
                break;
            }
            assert!(line.ends_with('\n'));
            if line.starts_with("@frame ") {
                let fields: Vec<u64> = line
                    .split_whitespace()
                    .skip(1)
                    .map(|v| v.parse().unwrap())
                    .collect();
                assert_eq!(fields, [sessions, current, w as u64, h as u64]);
                output.read_exact(&mut frame)?;
                current += 1;
                frames += 1;
            } else if line.starts_with("@pulse") {
                *beat.lock().unwrap() = Instant::now();
            } else if let Some(payload) = line.strip_prefix("@@") {
                let v: Value = serde_json::from_str(payload)?;
                match v["event"].as_str() {
                    Some("ready") => {
                        sessions += 1;
                        current = 0;
                        assert_eq!(v["session"], sessions);
                        for (i, cmd) in calls.iter().enumerate() {
                            writeln!(
                                input,
                                "{}",
                                json!({"op":"call","name":cmd[0],"args":cmd[1],"session":sessions,"request":i})
                            )?;
                        }
                    }
                    Some("reply") => {
                        assert_eq!(v["status"], 0, "{v}");
                        assert!(v["error"].is_null(), "{v}");
                        let i = replies % calls.len();
                        assert_eq!(v["name"], calls[i][0]);
                        if let Some(expected) = calls[i].get(2) {
                            assert_eq!(&v["result"], expected, "{v}");
                        }
                        replies += 1;
                    }
                    _ if v["error"].is_string() => eprintln!("{v}"),
                    _ => {}
                }
            } else {
                if line.starts_with("PASS ") {
                    passed = true;
                }
                if line.starts_with("resources ") {
                    eprint!("{line}");
                }
                if line.starts_with("sample,") {
                    let count = line.split(',').nth(2).unwrap().parse::<usize>().unwrap();
                    // The initial sample of each segment precedes ready and its first frame.
                    assert_eq!(frames, count + sessions as usize);
                }
                print!("{line}");
                io::stdout().flush()?;
            }
        }
        assert!(passed);
        assert_eq!(sessions, 51);
        assert_eq!(replies, calls.len() * 51);
        println!("received,{frames},sessions,{sessions},replies,{replies}");
        Ok(())
    });
    let start = Instant::now();
    while child.poll()?.is_none() {
        child.watchdog(*pulse.lock().unwrap(), Duration::from_secs(15))?;
        child.watchdog(start, Duration::from_secs(seconds + 30))?;
        std::thread::sleep(Duration::from_millis(25));
    }
    reader.join().unwrap()?;
    assert_eq!(child.poll()?, Some(0));
    Ok(())
}

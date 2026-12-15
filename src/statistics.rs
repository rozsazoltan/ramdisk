use crate::{runtime, windows::Result, write_counter::Counter};
use ramdisk::config::Config;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub started: u64,
    pub bytes: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Session {
    pub fn summary(self) -> String {
        format!(
            "Estimated SSD writes avoided: {:.3} GB (logical writes).",
            self.bytes as f64 / 1e9
        )
    }
}

type Sample = Arc<Mutex<Option<Session>>>;

// Keep optional counter I/O off the mount heartbeat path.
pub fn start(root: String) -> Sample {
    let sample = Sample::default();
    let latest = Arc::downgrade(&sample);
    let _ = thread::Builder::new()
        .name("write-counter".into())
        .spawn(move || {
            let started = now();
            let mut counter = Counter::default();
            loop {
                let value = counter
                    .sample(&root)
                    .ok()
                    .map(|bytes| Session { started, bytes });
                let Some(shared) = latest.upgrade() else {
                    break;
                };
                if let Ok(mut slot) = shared.lock() {
                    *slot = value;
                }
                drop(shared);
                thread::sleep(Duration::from_secs(2));
            }
        });
    sample
}

pub fn heartbeat(sample: &Sample) -> String {
    match sample.lock().ok().and_then(|s| *s) {
        Some(s) => format!("ready {} {}", s.started, s.bytes),
        None => "ready".into(),
    }
}

fn parse(text: &str) -> Option<Session> {
    let (start, count) = text.strip_prefix("ready ")?.split_once(' ')?;
    let started = start.parse().ok()?;
    if started == 0 || started > now() {
        return None;
    }
    Some(Session {
        started,
        bytes: count.parse().ok()?,
    })
}

pub fn read_session(config: &Config) -> Option<Session> {
    let mut text = String::new();
    File::open(config.ready_file())
        .ok()?
        .take(64)
        .read_to_string(&mut text)
        .ok()?;
    parse(&text)
}

// A stalled volume must not prevent Stop.
pub fn snapshot(config: &Config) -> Option<Session> {
    let config = config.clone();
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(read_session(&config));
        })
        .ok()?;
    rx.recv_timeout(Duration::from_millis(300)).ok().flatten()
}

fn utc(seconds: u64) -> Result<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToSystemTime(time: *const u64, date: *mut u16) -> i32;
    }
    let ticks = seconds
        .checked_add(11644473600)
        .and_then(|s| s.checked_mul(10_000_000))
        .ok_or("Invalid session timestamp")?;
    let mut date = [0u16; 8];
    if unsafe { FileTimeToSystemTime(&ticks, date.as_mut_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let [y, m, _, d, h, min, s, _] = date;
    Ok(format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z"))
}

pub fn append_csv(session: Session) -> Result<()> {
    let controller = runtime::verify_controller_for_elevation()?;
    let path = controller.with_file_name("statistics.csv");
    let mut file = if path.try_exists()? {
        runtime::verify_existing_file(&path, false)?;
        OpenOptions::new().append(true).open(&path)?
    } else {
        OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)?
    };
    let row = csv_row(session, now(), file.metadata()?.len() == 0)?;
    file.write_all(row.as_bytes())?;
    Ok(())
}

fn csv_row(session: Session, stopped: u64, header: bool) -> Result<String> {
    let mut row = String::new();
    if header {
        row.push_str("started_at,stopped_at,duration_seconds,estimated_saved_gb\r\n");
    }
    row.push_str(&format!(
        "{},{},{},{:.9}\r\n",
        utc(session.started)?,
        utc(stopped)?,
        stopped.saturating_sub(session.started),
        session.bytes as f64 / 1e9
    ));
    Ok(row)
}

#[test]
#[ignore = "requires a mounted WinFsp RAM disk with a writable Temp folder"]
fn live_counter_counts_overwrites() {
    let config = crate::settings::load().unwrap();
    assert!(std::path::Path::new(&config.ready_file()).is_file());
    let mut counter = Counter::default();
    let root = config.root();
    let path = std::path::Path::new(&config.temp_dir())
        .join(format!(".ramdisk-counter-test-{}", std::process::id()));
    use std::io::Seek;
    use std::os::windows::fs::OpenOptionsExt;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .custom_flags(0x04000000) // FILE_FLAG_DELETE_ON_CLOSE
        .open(path)
        .unwrap();
    let mut previous = counter.sample(&root).unwrap();
    let block = vec![0u8; 1024 * 1024];
    for _ in 0..2 {
        file.rewind().unwrap();
        file.write_all(&block).unwrap();
        file.sync_all().unwrap();
        let current = counter.sample(&root).unwrap();
        assert!(current - previous >= block.len() as u64);
        previous = current;
    }
}

#[test]
fn csv_has_one_header_and_utc_rows() {
    assert!(!Config::default().statistics_csv);
    let session = Session {
        started: 1704067200,
        bytes: 1_234_567_890,
    };
    let first = csv_row(session, session.started + 60, true).unwrap();
    let second = csv_row(session, session.started + 60, false).unwrap();
    assert_eq!(first.lines().count(), 2);
    assert!(first.ends_with(&second));
    assert_eq!(
        second,
        "2024-01-01T00:00:00Z,2024-01-01T00:01:00Z,60,1.234567890\r\n"
    );
}

#[test]
fn session_heartbeat_and_utc() {
    assert_eq!(parse("ready"), None);
    assert_eq!(parse("ready 123 invalid"), None);
    let session = Session {
        started: 1704067200,
        bytes: 5_000_000_000,
    };
    assert_eq!(
        parse(&heartbeat(&Arc::new(Mutex::new(Some(session))))),
        Some(session)
    );
    assert_eq!(utc(session.started).unwrap(), "2024-01-01T00:00:00Z");
    assert!(session.summary().contains("5.000 GB"));
}

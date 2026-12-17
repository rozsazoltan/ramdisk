use ramdisk::config::{same_redirect_folder, Config};
use crate::windows::{self as win, Result};
use std::{env, fs::{self, OpenOptions}, io::Write, os::windows::{fs::MetadataExt, process::CommandExt}, path::{Path, PathBuf}, process::{Command, Stdio}, sync::{atomic::{AtomicBool, Ordering}, Mutex, MutexGuard}, thread, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
static SESSION_ENDING: AtomicBool = AtomicBool::new(false);
static SESSION_EXIT: AtomicBool = AtomicBool::new(false);
static SESSION_CANCELED: AtomicBool = AtomicBool::new(false);
static REDIRECT_LOCK: Mutex<()> = Mutex::new(());
fn local_dir() -> Result<PathBuf> { Ok(PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?)) }
fn ssd_temp() -> Result<PathBuf> { let path = local_dir()?.join("Temp"); fs::create_dir_all(&path)?; Ok(path) }
fn append_log_in(dir: &Path, message: &str) {
    let _ = (|| -> Result<()> {
        fs::create_dir_all(dir)?;
        let dir_meta = fs::symlink_metadata(dir)?;
        if dir_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !dir_meta.is_dir() {
            return Err("Watchdog log directory is not a regular folder".into());
        }
        let file = dir.join("watchdog.log");
        match fs::symlink_metadata(&file) {
            Ok(meta)
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_file() =>
            {
                return Err("Watchdog log file is not a regular file".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if fs::metadata(&file).map(|m| m.len() > 1024*1024).unwrap_or(false) {
            let old = dir.join("watchdog.old.log"); let _ = fs::remove_file(&old); fs::rename(&file, old)?;
        }
        let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        writeln!(OpenOptions::new().create(true).append(true).open(file)?, "{ts} {message}")?;
        Ok(())
    })();
}
pub(crate) fn log(message: &str) {
    if let Ok(dir) = local_dir() {
        append_log_in(&dir.join("RAMDisk"), message);
    }
}
pub(crate) fn log_for_sid(sid: &str, message: &str) {
    if let Ok(profile) = win::profile_dir_for_sid(sid) {
        append_log_in(
            &profile.join("AppData").join("Local").join("RAMDisk"),
            message,
        );
        return;
    }
    log(message);
}
fn set_ram_temp(ram_temp: &str) -> Result<()> {
    let result = crate::user_temp::set_ram(ram_temp);
    win::broadcast_environment();
    result?;
    Ok(())
}
fn restore_original(ram_temp: &str) -> Result<bool> {
    win::require_user()?;
    let result = crate::user_temp::restore(ram_temp);
    win::broadcast_environment();
    Ok(result?)
}
pub fn restore_with(ram_temp: &str) -> Result<()> {
    restore_original(ram_temp).map(|_| ())
}
pub fn restore() -> Result<()> {
    let config = crate::settings::load()?;
    restore_with(&config.temp_dir())?;
    let restore_folders = crate::redirects::folders_to_restore(&config);
    if !restore_folders.is_empty() {
        save_redirect_state(&restore_folders, &[]);
    }
    let restored = crate::redirects::restore_all(&config);
    for event in &restored.events {
        log(event);
    }
    if !restored.is_ok() {
        let mut pending = Vec::new();
        crate::redirect_state::set_pending_from_failures(&mut pending, &restored.failed_folders);
        save_redirect_state(&pending, &restored.errors);
        if win::is_admin() {
            let mut updated = config.clone();
            updated.pending_redirect_restore = pending;
            if updated.validate().is_ok() {
                if let Err(error) = crate::settings::save(&updated) {
                    log(&format!("Cannot save pending restore state: {error}"));
                }
            }
        }
        return Err(restored.describe_restore().into());
    }
    save_redirect_state(&[], &[]);
    if !config.pending_redirect_restore.is_empty() && win::is_admin() {
        let mut updated = config.clone();
        updated.pending_redirect_restore.clear();
        if let Err(error) = crate::settings::save(&updated) {
            log(&format!("Cannot clear pending restore state: {error}"));
        }
    }
    Ok(())
}

// Probe in an isolated child so a stalled file system cannot block the watchdog.
pub fn probe() -> Result<()> {
    let config = crate::settings::load().map_err(|e| format!("Load probe settings: {e}"))?;
    let result = probe_inner(&config);
    if env::var_os("RAMDISK_PROBE_REPORT").is_some() {
        if let Ok(space) = win::disk_space(&config.root()) {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "capacity {} {}", space.total, space.free);
            let _ = out.flush();
        }
    }
    result
}
fn probe_inner(config: &Config) -> Result<()> {
    let age = fs::metadata(config.ready_file()).and_then(|m| m.modified())
        .map_err(|e| format!("Read heartbeat {}: {e}", config.ready_file()))?
        .elapsed().map_err(|e| format!("Heartbeat timestamp is in the future: {e}"))?;
    if age > Duration::from_secs(12) {
        return Err(format!("Stale RAM disk heartbeat: {} ms (limit 12000 ms)", age.as_millis()).into());
    }
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = Path::new(&config.temp_dir()).join(format!(".ramdisk-probe-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).map_err(|e| format!("Create probe directory in {}: {e}", config.temp_dir()))?;
    let result = (|| -> Result<()> {
        let file = dir.join("test.bin");
        fs::write(&file, b"ramdisk").map_err(|e| format!("Write probe file: {e}"))?;
        if fs::read(&file).map_err(|e| format!("Read probe file: {e}"))?.as_slice() != b"ramdisk" {
            return Err("Readback mismatch".into());
        }
        // Only the watchdog requests progress. A missing signal keeps the short deadline.
        if env::var_os("RAMDISK_PROBE_PROGRESS").is_some() {
            let _ = std::io::stdout().write_all(b"1\n");
        }
        fs::rename(&file, dir.join("renamed.bin")).map_err(|e| format!("Rename probe file: {e}"))?;
        fs::remove_file(dir.join("renamed.bin")).map_err(|e| format!("Delete probe file: {e}"))?;
        fs::remove_dir(&dir).map_err(|e| format!("Delete probe directory: {e}"))?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_dir_all(&dir); }
    result
}
fn readback_completed(pipe: &std::process::ChildStdout) -> bool {
    use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr::null_mut};
    #[link(name = "kernel32")]
    extern "system" {
        fn PeekNamedPipe(pipe: *mut c_void, buffer: *mut u8, size: u32,
            read: *mut u32, available: *mut u32, remaining: *mut u32) -> i32;
    }
    let mut marker = 0u8;
    let mut read = 0;
    // Never block the watchdog waiting for a stuck probe to report progress.
    let ok = unsafe {
        PeekNamedPipe(pipe.as_raw_handle(), &mut marker, 1, &mut read, null_mut(), null_mut())
    };
    ok != 0 && read == 1 && marker == b'1'
}

fn probe_limit(readback: bool) -> Duration {
    Duration::from_secs(if readback { 5 } else { 3 })
}

#[test]
#[ignore = "requires a running RAM disk and a built release controller"]
fn live_probe_reports_readback_without_consuming_the_marker() {
    let exe = env::var_os("RAMDISK_TEST_CONTROLLER").unwrap();
    let mut child = Command::new(exe).arg("probe")
        .env("RAMDISK_PROBE_PROGRESS", "1").stdout(Stdio::piped()).spawn().unwrap();
    assert!(child.wait().unwrap().success());
    let pipe = child.stdout.as_ref().unwrap();
    assert!(readback_completed(pipe));
    assert!(readback_completed(pipe));
}

#[test]
fn only_verified_readback_extends_the_probe_deadline() {
    assert_eq!(probe_limit(false), Duration::from_secs(3));
    assert_eq!(probe_limit(true), Duration::from_secs(5));
}

#[derive(Debug)]
struct ReadbackTimeout;

impl std::fmt::Display for ReadbackTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RAM disk probe timed out after 5 seconds during rename or cleanup after successful readback")
    }
}

impl std::error::Error for ReadbackTimeout {}

struct Health {
    result: Result<()>,
    capacity: Option<win::DiskSpace>,
}

fn parse_capacity_output(stdout: &[u8]) -> Option<win::DiskSpace> {
    let text = String::from_utf8_lossy(stdout);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("capacity") {
            continue;
        }
        let total = parts.next()?.parse::<u64>().ok()?;
        let free = parts.next()?.parse::<u64>().ok()?;
        if total > 0 && free <= total {
            return Some(win::DiskSpace { total, free });
        }
    }
    None
}

fn check_health() -> Health {
    let job = match win::Job::new() {
        Ok(job) => job,
        Err(error) => {
            return Health {
                result: Err(format!("Create probe job: {error}").into()),
                capacity: None,
            };
        }
    };
    let current_exe = match env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            return Health {
                result: Err(format!("Locate probe executable: {error}").into()),
                capacity: None,
            };
        }
    };
    let mut child = match Command::new(current_exe)
        .arg("probe")
        .env("RAMDISK_PROBE_PROGRESS", "1")
        .env("RAMDISK_PROBE_REPORT", "1")
        .creation_flags(win::CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return Health {
                result: Err(format!("Start probe: {error}").into()),
                capacity: None,
            };
        }
    };
    if let Err(error) = job.assign(&child) {
        let _ = child.kill();
        return Health {
            result: Err(format!("Assign probe job: {error}").into()),
            capacity: None,
        };
    }
    let started = Instant::now();
    let mut readback = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = match child.wait_with_output() {
                    Ok(output) => output,
                    Err(error) => {
                        return Health {
                            result: Err(format!("Read probe output: {error}").into()),
                            capacity: None,
                        };
                    }
                };
                let capacity = parse_capacity_output(&output.stdout);
                if status.success() {
                    return Health {
                        result: Ok(()),
                        capacity,
                    };
                }
                return Health {
                    result: Err(probe_failure(&status.to_string(), &output.stderr).into()),
                    capacity,
                };
            }
            Ok(None) => {}
            Err(error) => {
                return Health {
                    result: Err(format!("Check probe status: {error}").into()),
                    capacity: None,
                };
            }
        }
        let elapsed = started.elapsed();
        if elapsed >= probe_limit(false) && !readback {
            readback = child.stdout.as_ref().is_some_and(readback_completed);
        }
        if elapsed >= probe_limit(readback) {
            let _ = child.kill();
            let _ = child.wait();
            let result = if readback {
                Err(ReadbackTimeout.into())
            } else {
                Err("RAM disk probe timed out after 3 seconds before confirming readback".into())
            };
            return Health {
                result,
                capacity: None,
            };
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn probe_failure(status: &str, stderr: &[u8]) -> String {
    let message = String::from_utf8_lossy(stderr);
    let detail = message.trim().trim_start_matches("ramdisk: ").replace(['\r', '\n'], " ");
    if detail.is_empty() { format!("Probe failed ({status})") }
    else { format!("Probe failed ({status}): {detail}") }
}

#[test]
fn probe_failure_preserves_operation_and_handles_silent_exit() {
    assert_eq!(probe_failure("1", b"ramdisk: Rename probe file: denied (os error 5)\r\n"),
        "Probe failed (1): Rename probe file: denied (os error 5)");
    assert_eq!(probe_failure("2", b""), "Probe failed (2)");
}
fn load_config() -> Config {
    match crate::settings::load() {
        Ok(config) => config,
        Err(error) => {
            log(&format!("Config error: {error}; using defaults for fallback restore"));
            Config::default()
        }
    }
}
pub fn run() -> Result<()> {
    win::require_user()?;
    win::detach_console();
    let config = load_config();
    let ram_temp = config.temp_dir();
    let restored = restore_original(&ram_temp);
    match &restored {
        Ok(true) => log("Startup: original Windows TEMP/TMP settings restored where unchanged"),
        Ok(false) => log("Startup: no TEMP/TMP snapshot to restore"),
        Err(error) => log(&format!("Startup restore failed: {error}")),
    }
    let redirect_startup = crate::redirects::restore_all(&config);
    for event in &redirect_startup.events {
        log(event);
    }
    let mut pending_folders = Vec::new();
    crate::redirect_state::set_pending_from_failures(&mut pending_folders, &redirect_startup.failed_folders);
    if !redirect_startup.is_ok() {
        log(&format!(
            "Startup folder restore failed: {}; backup preserved; TEMP/TMP stay on SSD until restore completes.",
            redirect_startup.errors.join("; ")
        ));
    }
    save_redirect_state(&pending_folders, &redirect_startup.errors);
    let mut pending_redirect_restore = !pending_folders.is_empty();
    let result = match restored {
        Ok(_) => {
            let ssd = ssd_temp()?;
            // Keep this process independent of its inherited TEMP values.
            env::set_var("TEMP", &ssd);
            env::set_var("TMP", &ssd);
            if let Err(error) = thread::Builder::new().name("tray".into()).spawn(|| {
                if let Err(error) = crate::tray_ui::run() {
                    log(&format!("Tray unavailable: {error}"));
                }
            }) {
                log(&format!("Tray thread unavailable: {error}"));
            }
            monitor(&config, &mut pending_redirect_restore, &mut pending_folders)
        }
        Err(error) => Err(error),
    };
    if let Err(ref error) = result {
        log(&format!("Watchdog error: {error}"));
        let fallback = restore_original(&ram_temp);
        if let Err(fallback_error) = &fallback {
            log(&format!("Fallback failed: {fallback_error}"));
        }
        let fallback_config = crate::settings::load().unwrap_or_else(|_| config.clone());
        let restore_config = redirect_restore_config(&config, &fallback_config);
        let redirect_fallback = crate::redirects::restore_all(&restore_config);
        for event in &redirect_fallback.events {
            log(event);
        }
        if redirect_fallback.is_ok() {
            pending_folders.clear();
            save_redirect_state(&pending_folders, &[]);
        } else {
            crate::redirect_state::set_pending_from_failures(&mut pending_folders, &redirect_fallback.failed_folders);
            save_redirect_state(&pending_folders, &redirect_fallback.errors);
            log(&format!("Fallback folder restore failed: {}", redirect_fallback.errors.join("; ")));
        }
        // Synchronous grace period allows the notification thread to open its window.
        let outcome = match fallback {
            Ok(true) => "Original Windows TEMP/TMP settings restored where values still contained the RAM disk path.",
            Ok(false) => "No saved TEMP/TMP settings were available; check whether values still point to the RAM disk.",
            Err(_) => "Fallback restore failed; TEMP/TMP may still point to the RAM disk. Check settings manually.",
        };
        let redirect_note = if redirect_fallback.is_ok() {
            String::new()
        } else {
            format!(
                "\n\nFolder restore failed; backups were preserved. Close programs using the folders and check watchdog.log.\n{}",
                redirect_fallback.errors.join("; ")
            )
        };
        win::popup(fallback_config.fallback_text(&format!("RAM disk monitor failed. Check TEMP/TMP and watchdog.log.\n\n{error}\n\n{outcome}{redirect_note}\nRestart affected apps to inherit current settings.")));
        thread::sleep(Duration::from_secs(10));
    }
    result
}
fn redirect_lock() -> MutexGuard<'static, ()> {
    REDIRECT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_unless_session_ending() -> Option<MutexGuard<'static, ()>> {
    let guard = redirect_lock();
    if SESSION_ENDING.load(Ordering::Acquire) {
        None
    } else {
        Some(guard)
    }
}

pub(crate) fn restore_on_session_end() {
    if SESSION_ENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    SESSION_CANCELED.store(false, Ordering::Release);
    let _guard = redirect_lock();
    log("Session ending: restoring folder redirects and TEMP/TMP");
    match crate::settings::load() {
        Ok(config) => {
            let restored = crate::redirects::restore_all(&config);
            log_redirect_events(&restored);
            if restored.is_ok() {
                save_redirect_state(&[], &[]);
                log("Session ending: folder redirects restored");
            } else {
                let mut pending = Vec::new();
                crate::redirect_state::set_pending_from_failures(
                    &mut pending,
                    &restored.failed_folders,
                );
                save_redirect_state(&pending, &restored.errors);
                log(&format!(
                    "Session ending: folder restore failed: {}; backup preserved",
                    restored.errors.join("; ")
                ));
            }
            match restore_original(&config.temp_dir()) {
                Ok(true) => log("Session ending: original Windows TEMP/TMP settings restored"),
                Ok(false) => log("Session ending: no TEMP/TMP snapshot to restore"),
                Err(error) => log(&format!("Session ending: TEMP/TMP restore failed: {error}")),
            }
        }
        Err(error) => log(&format!("Session ending: cannot load config: {error}")),
    }
}

pub(crate) fn finish_session_end() {
    SESSION_EXIT.store(true, Ordering::Release);
}

pub(crate) fn cancel_session_end() {
    if SESSION_ENDING.swap(false, Ordering::AcqRel) {
        SESSION_EXIT.store(false, Ordering::Release);
        SESSION_CANCELED.store(true, Ordering::Release);
        log("Session ending cancelled; reapplying RAM disk state");
    }
}

fn save_redirect_state(pending_folders: &[String], errors: &[String]) {
    if let Err(error) = crate::redirect_state::save_current(pending_folders, errors) {
        log(&format!("Cannot save redirect restore state: {error}"));
    }
}

fn record_redirect_failures(pending_folders: &mut Vec<String>, outcome: &crate::redirects::Outcome) {
    if outcome.failed_folders.is_empty() {
        return;
    }
    crate::redirect_state::set_pending_from_failures(pending_folders, &outcome.failed_folders);
    save_redirect_state(pending_folders, &outcome.errors);
}

fn log_redirect_events(outcome: &crate::redirects::Outcome) {
    for event in &outcome.events {
        if event.starts_with("Restore ") || event.starts_with("Apply failed:") {
            log(event);
        }
    }
}

fn report_redirect_error(message: &str, last_log: &mut Option<Instant>, notified: &mut bool) {
    let now = Instant::now();
    if last_log
        .map(|time| now.duration_since(time) >= Duration::from_secs(60))
        .unwrap_or(true)
    {
        log(message);
        *last_log = Some(now);
    }
    if !*notified {
        *notified = true;
        win::popup_with_title(
            "RAMDisk - Folder redirection",
            format!("{message}\n\nClose programs using the folder. RAMDisk will keep retrying and log details to watchdog.log."),
        );
    }
}
fn include_redirects(target: &mut Config, source: &Config) {
    for folder in source.redirect_folders.iter().chain(&source.pending_redirect_restore) {
        if !target.redirect_folders.iter().chain(&target.pending_redirect_restore)
            .any(|existing| same_redirect_folder(existing, folder))
        {
            target.redirect_folders.push(folder.clone());
        }
    }
}

fn redirect_restore_config(first: &Config, second: &Config) -> Config {
    let mut config = first.clone();
    include_redirects(&mut config, second);
    config
}

fn clear_redirect_tracking(config: &Config) -> Config {
    let mut config = config.clone();
    config.redirect_folders.clear();
    config.pending_redirect_restore.clear();
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_tracker_notifies_once_at_90_and_95_until_hysteresis_reset() {
        let mut tracker = CapacityTracker::default();
        let space = |percent: u64| win::DiskSpace {
            total: 1000,
            free: 1000 - percent * 10,
        };
        assert_eq!(tracker.observe(space(89)), None);
        assert_eq!(tracker.observe(space(90)), Some(90));
        assert_eq!(tracker.observe(space(92)), None);
        assert_eq!(tracker.observe(space(95)), Some(95));
        assert_eq!(tracker.observe(space(99)), None);
        assert_eq!(tracker.observe(space(86)), None);
        assert_eq!(tracker.observe(space(84)), None);
        assert_eq!(tracker.observe(space(90)), Some(90));
        let mut direct = CapacityTracker::default();
        assert_eq!(direct.observe(space(96)), Some(95));
        assert_eq!(direct.observe(win::DiskSpace { total: 0, free: 0 }), None);
    }

    #[test]
    fn parses_capacity_report_and_identifies_mbx_redirects() {
        assert_eq!(
            parse_capacity_output(b"1\ncapacity 1000 100\n"),
            Some(win::DiskSpace { total: 1000, free: 100 })
        );
        assert_eq!(parse_capacity_output(b"capacity 1000 2000\n"), None);
        assert_eq!(format_bytes(1024), "1.0 KiB");
        let config = Config {
            redirect_folders: vec![
                r"C:\Users\dev\AppData\Local\mbx\targets".into(),
                r"C:\Users\dev\AppData\Local\mbx\incremental".into(),
                r"C:\Users\dev\AppData\Local\npm-cache".into(),
            ],
            ..Config::default()
        };
        assert_eq!(mbx_folders(&config).len(), 2);
        assert!(mbx_note(&config).contains("MBX"));
    }

    #[test]
    fn restore_tracking_keeps_partial_folders_and_deduplicates_paths() {
        let first = Config {
            redirect_folders: vec![r"C:\OldCache".into()],
            pending_redirect_restore: vec![r"E:\Pending".into()],
            ..Config::default()
        };
        let second = Config {
            redirect_folders: vec![r"c:\oldcache\".into(), r"D:\NewCache".into()],
            pending_redirect_restore: vec![r"E:\Pending".into()],
            ..first.clone()
        };
        let merged = redirect_restore_config(&first, &second);
        assert_eq!(merged.redirect_folders, vec![r"C:\OldCache".to_string(), r"D:\NewCache".to_string()]);
        assert_eq!(merged.pending_redirect_restore, vec![r"E:\Pending".to_string()]);
    }
}

#[derive(Default)]
enum StartupRetry {
    #[default]
    Available,
    Pending,
    Used,
}

impl StartupRetry {
    fn should_notify(&mut self, late_timeout: bool, uptime_ms: u64, due: bool) -> bool {
        match self {
            Self::Available if late_timeout && uptime_ms < 60_000 => {
                *self = Self::Pending;
                false
            }
            Self::Pending => {
                *self = Self::Used;
                true
            }
            _ => due,
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", units[unit])
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

fn capacity_summary(space: win::DiskSpace) -> String {
    format!(
        "{:.1}% used ({} of {}, {} free)",
        space.used_percent(),
        format_bytes(space.used()),
        format_bytes(space.total),
        format_bytes(space.free)
    )
}

fn memory_summary(memory: win::MemoryStatus) -> String {
    format!(
        "{}% in use ({} available of {})",
        memory.load_percent,
        format_bytes(memory.available_physical),
        format_bytes(memory.total_physical)
    )
}

fn mbx_folders(config: &Config) -> Vec<String> {
    let mut folders: Vec<String> = config
        .redirect_folders
        .iter()
        .chain(&config.pending_redirect_restore)
        .filter(|folder| folder.to_ascii_lowercase().contains("\\mbx\\"))
        .cloned()
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

fn mbx_note(config: &Config) -> String {
    let folders = mbx_folders(config);
    if folders.is_empty() {
        String::new()
    } else {
        format!(
            "MBX folders are redirected to the RAM disk: {}. MBX can grow its cache beyond the RAM disk limit; lower the MBX cache limit or disable those folder redirects.",
            folders.join(", ")
        )
    }
}

#[derive(Default)]
struct CapacityTracker {
    level: u8,
}

impl CapacityTracker {
    fn observe(&mut self, space: win::DiskSpace) -> Option<u8> {
        if space.total == 0 {
            return None;
        }
        let used = u128::from(space.used()) * 100;
        let total = u128::from(space.total);
        let threshold = if used >= total * 95 {
            95
        } else if used >= total * 90 {
            90
        } else {
            0
        };
        if threshold == 0 && used < total * 85 {
            self.level = 0;
        }
        if threshold > self.level {
            self.level = threshold;
            Some(threshold)
        } else {
            None
        }
    }
}

fn diagnostic_note(
    capacity: Option<win::DiskSpace>,
    memory: Option<win::MemoryStatus>,
    config: &Config,
) -> String {
    let mut lines = Vec::new();
    lines.push(match capacity {
        Some(space) => format!("Last RAM disk capacity sample: {}", capacity_summary(space)),
        None => "No RAM disk capacity sample was available before the failure".into(),
    });
    if let Some(memory) = memory {
        lines.push(format!("System memory: {}", memory_summary(memory)));
    }
    let mbx = mbx_note(config);
    if !mbx.is_empty() {
        lines.push(mbx);
    }
    lines.join("\n")
}

fn notify_capacity(
    threshold: u8,
    space: win::DiskSpace,
    config: &Config,
    memory: Option<win::MemoryStatus>,
) {
    let title = if threshold >= 95 {
        "RAMDisk - RAM disk almost full"
    } else {
        "RAMDisk - RAM disk capacity warning"
    };
    let mbx = mbx_note(config);
    let memory_line = memory
        .map(|memory| format!("System memory: {}.\n", memory_summary(memory)))
        .unwrap_or_default();
    let mbx_line = if mbx.is_empty() {
        String::new()
    } else {
        format!("{mbx}\n")
    };
    log(&format!(
        "Capacity threshold {threshold}% reached: {}; memory: {}; {}",
        capacity_summary(space),
        memory
            .map(memory_summary)
            .unwrap_or_else(|| "unavailable".into()),
        mbx.replace('\n', " ")
    ));
    win::popup_with_title(
        title,
        format!(
            "RAM disk capacity warning: {}% threshold reached.\nCurrent usage: {}.\n{}{}\nClose applications using the drive or stop RAMDisk to discard its contents before the drive fills and stalls. Details were logged to watchdog.log.",
            threshold,
            capacity_summary(space),
            memory_line,
            mbx_line
        ),
    );
}

fn monitor(config: &Config, pending_restore: &mut bool, pending_folders: &mut Vec<String>) -> Result<()> {
    let mut retry = StartupRetry::default();
    let started = Instant::now();
    let ram_temp = config.temp_dir();
    let mut desired = config.clone();
    let mut tracked = config.clone();
    if !*pending_restore {
        tracked = clear_redirect_tracking(&tracked);
    }
    let mut ram = false;
    let mut notified = false;
    let mut good = 0u32;
    let mut redirects_applied = false;
    let mut last_redirect_log: Option<Instant> = None;
    let mut redirect_notified = false;
    let mut capacity_tracker = CapacityTracker::default();
    let mut last_capacity: Option<win::DiskSpace> = None;
    let mut last_memory: Option<win::MemoryStatus> = None;
    loop {
        while SESSION_ENDING.load(Ordering::Acquire) {
            if SESSION_EXIT.load(Ordering::Acquire) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        if SESSION_CANCELED.swap(false, Ordering::AcqRel) {
            let _guard = redirect_lock();
            if let Some(state) = crate::redirect_state::current_user_path()
                .and_then(|path| crate::redirect_state::load_path(&path))
            {
                *pending_folders = state.pending_redirect_restore;
            } else {
                pending_folders.clear();
            }
            *pending_restore = !pending_folders.is_empty();
            tracked = if *pending_restore {
                desired.clone()
            } else {
                clear_redirect_tracking(&desired)
            };
            ram = false;
            redirects_applied = false;
            redirect_notified = false;
            notified = false;
            good = 0;
            retry = StartupRetry::default();
            log("Session end cancelled; reapplying RAM disk state");
        }
        match crate::settings::load() {
            Ok(latest) if config.same_except_redirect_folders(&latest) => desired = latest,
            Ok(latest) if latest != desired => report_redirect_error(
                "Non-folder settings changed while the RAM disk was running; restart it to use those settings",
                &mut last_redirect_log,
                &mut redirect_notified,
            ),
            Err(error) => report_redirect_error(
                &format!("Cannot reload folder settings: {error}"),
                &mut last_redirect_log,
                &mut redirect_notified,
            ),
            _ => {}
        }
        let health = check_health();
        let sample = health.capacity;
        if let Some(space) = sample {
            last_capacity = Some(space);
        }
        if let Ok(memory) = win::memory_status() {
            last_memory = Some(memory);
        }
        match health.result {
            Ok(()) => {
            let Some(_guard) = lock_unless_session_ending() else { continue; };
            if matches!(retry, StartupRetry::Pending) {
                retry = StartupRetry::Used;
                log("Startup probe retry passed");
            }
            good = good.saturating_add(1);
            if *pending_restore {
                let restore_config = redirect_restore_config(&tracked, &desired);
                let out = crate::redirects::restore_all(&restore_config);
                log_redirect_events(&out);
                if out.is_ok() {
                    *pending_restore = false;
                    pending_folders.clear();
                    save_redirect_state(pending_folders, &[]);
                    tracked = clear_redirect_tracking(&desired);
                    redirects_applied = false;
                    redirect_notified = false;
                    if out.changed > 0 {
                        log(&format!("Folder redirects restored: {} changed", out.changed));
                    }
                } else {
                    record_redirect_failures(pending_folders, &out);
                    report_redirect_error(
                        &format!(
                            "Folder restore failed: {}; TEMP/TMP remain on SSD until restore completes and backup is preserved.",
                            out.errors.join("; ")
                        ),
                        &mut last_redirect_log,
                        &mut redirect_notified,
                    );
                }
            }
            if !ram && good >= 2 && !*pending_restore {
                set_ram_temp(&ram_temp)?;
                ram = true; notified = false;
                let ready_capacity = sample
                    .map(|space| format!("; capacity {}", capacity_summary(space)))
                    .unwrap_or_default();
                log(&format!("RAM disk ready: {ram_temp}{ready_capacity}"));
            }
            if ram && !*pending_restore && (!redirects_applied || tracked != desired) {
                let mut attempted = tracked.clone();
                include_redirects(&mut attempted, &desired);
                let out = crate::redirects::reconcile(&attempted, &desired);
                log_redirect_events(&out);
                if out.is_ok() {
                    tracked = desired.clone();
                    redirects_applied = true;
                    redirect_notified = false;
                    pending_folders.clear();
                    save_redirect_state(pending_folders, &[]);
                    if out.changed > 0 {
                        log(&format!(
                            "Folder redirects applied: {} active, {} changed",
                            out.active, out.changed
                        ));
                    }
                } else {
                    tracked = attempted;
                    redirects_applied = false;
                    record_redirect_failures(pending_folders, &out);
                    report_redirect_error(
                        &format!("Folder redirect failed: {}", out.errors.join("; ")),
                        &mut last_redirect_log,
                        &mut redirect_notified,
                    );
                }
            }
            if ram {
                if let Some(space) = sample {
                    if let Some(threshold) = capacity_tracker.observe(space) {
                        notify_capacity(threshold, space, &desired, last_memory);
                    }
                }
            }
            }
            Err(reason) => {
            let Some(_guard) = lock_unless_session_ending() else { continue; };
            good = 0;
            let diagnostic = diagnostic_note(last_capacity, last_memory, &desired);
            let notify = !notified && retry.should_notify(
                reason.is::<ReadbackTimeout>(),
                win::uptime_ms(),
                ram || started.elapsed() >= Duration::from_secs(30),
            );
            if matches!(retry, StartupRetry::Pending) {
                log(&format!(
                    "Startup fallback: {reason}; {}; retrying on the next health check",
                    diagnostic.replace('\n', "; ")
                ));
            }
            if notify {
                log(&format!(
                    "Fallback reason: {reason}; {}",
                    diagnostic.replace('\n', "; ")
                ));
            }
            if ram {
                restore_original(&ram_temp)?;
                ram = false;
                log("Fallback: original Windows TEMP/TMP settings restored");
            }
            let mut fallback_redirect_error = None;
            if redirects_applied || *pending_restore || !tracked.redirect_folders.is_empty()
                || !tracked.pending_redirect_restore.is_empty()
            {
                let restore_config = redirect_restore_config(&tracked, &desired);
                let out = crate::redirects::restore_all(&restore_config);
                log_redirect_events(&out);
                if out.is_ok() {
                    redirects_applied = false;
                    *pending_restore = false;
                    pending_folders.clear();
                    save_redirect_state(pending_folders, &[]);
                    tracked = clear_redirect_tracking(&desired);
                    if out.changed > 0 {
                        log(&format!("Fallback: restored {} redirected folders", out.changed));
                    }
                } else {
                    redirects_applied = false;
                    *pending_restore = true;
                    record_redirect_failures(pending_folders, &out);
                    tracked = restore_config;
                    let message = format!(
                        "Fallback folder restore failed: {}; backup preserved.",
                        out.errors.join("; ")
                    );
                    report_redirect_error(&message, &mut last_redirect_log, &mut redirect_notified);
                    fallback_redirect_error = Some(message);
                }
            }
            if notify {
                notified = true;
                log("Fallback notification");
                let redirect_note = fallback_redirect_error
                    .map(|error| format!("\n\n{error}"))
                    .unwrap_or_default();
                win::popup(config.fallback_text(&format!("RAM disk unavailable: {reason}\n\n{diagnostic}\n\nOriginal Windows TEMP/TMP settings were restored where unchanged.\n\nRestart affected apps to inherit the restored settings.{redirect_note}")));
            }
            }
        }
        for _ in 0..30 {
            if SESSION_ENDING.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

use crate::windows::{self as win, Result};
use std::{env, fs::{self, OpenOptions}, io::Write, os::windows::process::CommandExt, path::{Path, PathBuf}, process::{Command, Stdio}, thread, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

fn local_dir() -> Result<PathBuf> { Ok(PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?)) }
fn ssd_temp() -> Result<PathBuf> { let path = local_dir()?.join("Temp"); fs::create_dir_all(&path)?; Ok(path) }
fn log(message: &str) {
    let _ = (|| -> Result<()> {
        let dir = local_dir()?.join("RAMDisk"); fs::create_dir_all(&dir)?;
        let file = dir.join("watchdog.log");
        if fs::metadata(&file).map(|m| m.len() > 1024*1024).unwrap_or(false) {
            let old = dir.join("watchdog.old.log"); let _ = fs::remove_file(&old); fs::rename(&file, old)?;
        }
        let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        writeln!(OpenOptions::new().create(true).append(true).open(file)?, "{ts} {message}")?;
        Ok(())
    })();
}
fn set_temp(path: &Path) -> Result<()> {
    for key in ["TEMP", "TMP"] {
        win::checked(win::system_tool("reg.exe")?.args(["add", r"HKCU\Environment", "/v", key, "/t", "REG_SZ", "/d"]).arg(path).arg("/f"))?;
    }
    win::broadcast_environment();
    Ok(())
}
pub fn restore() -> Result<()> { win::require_user()?; set_temp(&ssd_temp()?) }

// Probe in an isolated child so a stalled file system cannot block the watchdog.
pub fn probe() -> Result<()> {
    let age = fs::metadata(win::READY)?.modified()?.elapsed()?;
    if age > Duration::from_secs(12) { return Err("Stale RAM disk heartbeat".into()); }
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = Path::new(win::TEMP).join(format!(".ramdisk-probe-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir)?;
    let result = (|| -> Result<()> {
        let file = dir.join("test.bin");
        fs::write(&file, b"ramdisk")?;
        if fs::read(&file)?.as_slice() != b"ramdisk" { return Err("Readback mismatch".into()); }
        fs::rename(&file, dir.join("renamed.bin"))?;
        fs::remove_file(dir.join("renamed.bin"))?;
        fs::remove_dir(&dir)?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_dir_all(&dir); }
    result
}
fn healthy() -> bool {
    let result = (|| -> Result<bool> {
        let job = win::Job::new()?;
        let mut child = Command::new(env::current_exe()?).arg("probe")
            .creation_flags(win::CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        if let Err(error) = job.assign(&child) { let _ = child.kill(); return Err(error); }
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait()? { return Ok(status.success()); }
            if Instant::now() >= until { let _ = child.kill(); return Ok(false); }
            thread::sleep(Duration::from_millis(100));
        }
    })();
    result.unwrap_or(false)
}
pub fn run() -> Result<()> {
    win::require_user()?;
    win::detach_console();
    let ssd = ssd_temp()?;
    // Keep this process independent of its inherited TEMP values.
    env::set_var("TEMP", &ssd); env::set_var("TMP", &ssd);
    let result = monitor(&ssd);
    if let Err(ref error) = result {
        log(&format!("Watchdog error: {error}"));
        if let Err(fallback) = set_temp(&ssd) { log(&format!("Fallback failed: {fallback}")); }
        // Synchronous grace period allows the notification thread to open its window.
        win::popup(format!("RAM disk monitor failed. Check TEMP/TMP and watchdog.log.\n\n{error}"));
        thread::sleep(Duration::from_secs(10));
    }
    result
}
fn monitor(ssd: &Path) -> Result<()> {
    let started = Instant::now();
    let mut ram = false;
    let mut notified = false;
    let mut good = 0u32;
    set_temp(ssd)?;
    log("Startup: SSD TEMP");
    loop {
        if healthy() {
            good = good.saturating_add(1);
            if !ram && good >= 2 {
                set_temp(Path::new(win::TEMP))?;
                ram = true; notified = false;
                log("RAM disk ready: R:\\Temp");
            }
        } else {
            good = 0;
            let was_ram = ram;
            if ram {
                set_temp(ssd)?;
                ram = false;
                log("Fallback: RAM disk unavailable; SSD TEMP restored");
            }
            if !notified && (was_ram || started.elapsed() >= Duration::from_secs(30)) {
                notified = true;
                log("Fallback notification");
                win::popup(format!("RAM disk unavailable. TEMP and TMP switched to SSD.\n\n{}\n\nRestart apps using the old TEMP path.", ssd.display()));
            }
        }
        thread::sleep(Duration::from_secs(3));
    }
}

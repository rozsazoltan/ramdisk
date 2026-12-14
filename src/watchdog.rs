use ramdisk::config::Config;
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
    restore_with(&config.temp_dir())
}

// Probe in an isolated child so a stalled file system cannot block the watchdog.
pub fn probe() -> Result<()> {
    let config = crate::settings::load()?;
    let age = fs::metadata(config.ready_file())?.modified()?.elapsed()?;
    if age > Duration::from_secs(12) { return Err("Stale RAM disk heartbeat".into()); }
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = Path::new(&config.temp_dir()).join(format!(".ramdisk-probe-{}-{nonce}", std::process::id()));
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
    let result = match restored {
        Ok(_) => {
            let ssd = ssd_temp()?;
            // Keep this process independent of its inherited TEMP values.
            env::set_var("TEMP", &ssd);
            env::set_var("TMP", &ssd);
            monitor(&config)
        }
        Err(error) => Err(error),
    };
    if let Err(ref error) = result {
        log(&format!("Watchdog error: {error}"));
        let fallback = restore_original(&ram_temp);
        if let Err(fallback_error) = &fallback {
            log(&format!("Fallback failed: {fallback_error}"));
        }
        // Synchronous grace period allows the notification thread to open its window.
        let outcome = match fallback {
            Ok(true) => "Original Windows TEMP/TMP settings restored where values still contained the RAM disk path.",
            Ok(false) => "No saved TEMP/TMP settings were available; check whether values still point to the RAM disk.",
            Err(_) => "Fallback restore failed; TEMP/TMP may still point to the RAM disk. Check settings manually.",
        };
        win::popup(config.fallback_text(&format!("RAM disk monitor failed. Check TEMP/TMP and watchdog.log.\n\n{error}\n\n{outcome}\nRestart affected apps to inherit current settings.")));
        thread::sleep(Duration::from_secs(10));
    }
    result
}
fn monitor(config: &Config) -> Result<()> {
    let started = Instant::now();
    let ram_temp = config.temp_dir();
    let mut ram = false;
    let mut notified = false;
    let mut good = 0u32;
    loop {
        if healthy() {
            good = good.saturating_add(1);
            if !ram && good >= 2 {
                set_ram_temp(&ram_temp)?;
                ram = true; notified = false;
                log(&format!("RAM disk ready: {ram_temp}"));
            }
        } else {
            good = 0;
            let was_ram = ram;
            if ram {
                restore_original(&ram_temp)?;
                ram = false;
                log("Fallback: original Windows TEMP/TMP settings restored");
            }
            if !notified && (was_ram || started.elapsed() >= Duration::from_secs(30)) {
                notified = true;
                log("Fallback notification");
                win::popup(config.fallback_text("RAM disk unavailable. Original Windows TEMP/TMP settings were restored where unchanged.\n\nRestart affected apps to inherit the restored settings."));
            }
        }
        thread::sleep(Duration::from_secs(3));
    }
}

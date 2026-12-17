use crate::windows::{self as win, Result};
use std::{env, fs, os::windows::process::CommandExt, path::Path, process::{Command, Stdio}, thread, time::{Duration, Instant}};

fn manager_mount_point(drive: &str) -> String {
    // WinFsp needs Mount Manager registration for DOS paths from GetFinalPathNameByHandleW.
    format!(r"\\.\{drive}")
}

fn root_sddl(sid: &str) -> String {
    // The selected user needs full control of the whole RAM disk, inherited by every child.
    format!("O:SYG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})")
}

pub fn run(sid: &str) -> Result<()> {
    win::require_admin()?;
    if !win::valid_sid(sid) || sid == "S-1-5-18" { return Err("Invalid interactive user SID".into()); }
    let config = crate::settings::load()?;
    let root = config.root();
    if Path::new(&root).try_exists()? { return Err(format!("{root} is already mounted; refusing to replace it").into()); }
    let restore_folders = crate::redirects::folders_to_restore(&config);
    if !restore_folders.is_empty() {
        let mut pending_config = config.clone();
        pending_config.pending_redirect_restore = restore_folders.clone();
        if let Err(error) = pending_config.validate() {
            let message = format!("Cannot validate pending restore state: {error}");
            crate::watchdog::log_for_sid(sid, &message);
            return Err(message.into());
        }
        if let Err(error) = crate::settings::save(&pending_config) {
            let message = format!("Cannot persist pending restore state: {error}");
            crate::watchdog::log_for_sid(sid, &message);
            return Err(message.into());
        }
        crate::watchdog::log_for_sid(
            sid,
            &format!("Folder restore pending: {} folder(s)", restore_folders.len()),
        );
    }
    let restore = crate::redirects::restore_all(&config);
    for event in &restore.events {
        crate::watchdog::log_for_sid(sid, event);
    }
    if !restore.is_ok() {
        let mut updated = config.clone();
        crate::redirect_state::set_pending_from_failures(
            &mut updated.pending_redirect_restore,
            &restore.failed_folders,
        );
        if let Err(error) = updated.validate() {
            crate::watchdog::log_for_sid(
                sid,
                &format!("Cannot validate pending restore state: {error}"),
            );
        } else if let Err(error) = crate::settings::save(&updated) {
            crate::watchdog::log_for_sid(
                sid,
                &format!("Cannot persist pending restore state: {error}"),
            );
        }
        let error = format!(
            "Cannot mount {} before folder restore completes; backup preserved: {}",
            root,
            restore.errors.join("; ")
        );
        crate::watchdog::log_for_sid(sid, &error);
        return Err(error.into());
    }
    if !restore_folders.is_empty() {
        let mut updated = config.clone();
        updated.pending_redirect_restore.clear();
        crate::settings::save(&updated)?;
        crate::watchdog::log_for_sid(
            sid,
            "Folder restore completed; pending_redirect_restore cleared",
        );
    }
    crate::redirect_state::clear_for_sid(sid);
    if crate::update::before_service_start() { return Ok(()); }
    let exe = env::current_exe()?.with_file_name("memefs-x64.exe");
    let sddl = root_sddl(sid);
    let size = config.ram_bytes().to_string();
    let mount_point = manager_mount_point(&config.mount_point());
    let temp = config.temp_dir();
    let folders = crate::redirects::folders_root(&config);
    let ready = config.ready_file();
    let job = win::Job::new()?;
    let mut child = Command::new(&exe)
        .args(["-i", "-F", "NTFS", "-l", "RAMDisk", "-s", &size, "-m", &mount_point, "-S", &sddl])
        .current_dir(exe.parent().ok_or("Invalid executable path")?)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .creation_flags(win::CREATE_NO_WINDOW).spawn()?;
    if let Err(error) = job.assign(&child) { let _ = child.kill(); let _ = child.wait(); return Err(error); }
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait()? { return Err(format!("memefs exited: {status}").into()); }
        if Path::new(&root).try_exists()? { break; }
        if Instant::now() >= deadline { return Err("Mount timed out".into()); }
        thread::sleep(Duration::from_millis(300));
    }
    for dir in [&temp, &folders] {
        fs::create_dir(dir)?;
        win::checked(win::system_tool("icacls.exe")?.arg(dir).args(["/grant:r", &format!("*{sid}:(OI)(CI)F")]))?;
    }
    fs::canonicalize(&temp).map_err(|error| format!("Cannot resolve mounted TEMP path {temp}: {error}"))?;
    fs::write(&ready, b"ready")?;
    win::checked(win::system_tool("icacls.exe")?.arg(&ready).args(["/grant:r", &format!("*{sid}:(R)")]))?;
    let stats = crate::statistics::start(root);
    loop {
        if let Some(status) = child.try_wait()? { return Err(format!("memefs exited: {status}").into()); }
        crate::redirect_state::sync_config_pending(sid);
        fs::write(&ready, crate::statistics::heartbeat(&stats))?;
        thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_memefs_receives_the_mount_manager_prefix() {
        let config = ramdisk::config::Config { drive_letter: 'Q', ..Default::default() };
        assert_eq!(manager_mount_point(&config.mount_point()), r"\\.\Q:");
        assert_eq!(config.temp_dir(), r"Q:\Temp");
    }

    #[test]
    fn root_security_descriptor_grants_inherited_full_access_to_selected_user() {
        let sid = "S-1-5-21-1-2-3-1001";
        let sddl = root_sddl(sid);
        assert!(sddl.contains("(A;OICI;FA;;;SY)"));
        assert!(sddl.contains("(A;OICI;FA;;;BA)"));
        assert!(sddl.contains(&format!("(A;OICI;FA;;;{sid})")));
        assert!(!sddl.contains("FRFX"));
    }
}

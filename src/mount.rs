use crate::windows::{self as win, Result};
use std::{env, fs, os::windows::process::CommandExt, path::Path, process::{Command, Stdio}, thread, time::{Duration, Instant}};

pub fn run(sid: &str) -> Result<()> {
    win::require_admin()?;
    if !win::valid_sid(sid) || sid == "S-1-5-18" { return Err("Invalid interactive user SID".into()); }
    if Path::new(win::ROOT).try_exists()? { return Err("R: is already mounted; refusing to replace it".into()); }
    let exe = env::current_exe()?.with_file_name("memefs-x64.exe");
    let sddl = format!("O:SYG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;FRFX;;;{sid})");
    let job = win::Job::new()?;
    let mut child = Command::new(&exe)
        .args(["-i", "-F", "NTFS", "-l", "RAMDisk", "-s", "8589934592", "-m", r"\\.\R:", "-S", &sddl])
        .current_dir(exe.parent().ok_or("Invalid executable path")?)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .creation_flags(win::CREATE_NO_WINDOW).spawn()?;
    if let Err(error) = job.assign(&child) { let _ = child.kill(); let _ = child.wait(); return Err(error); }
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait()? { return Err(format!("memefs exited: {status}").into()); }
        if Path::new(win::ROOT).try_exists()? { break; }
        if Instant::now() >= deadline { return Err("Mount timed out".into()); }
        thread::sleep(Duration::from_millis(300));
    }
    fs::create_dir(win::TEMP)?;
    win::checked(win::system_tool("icacls.exe")?.args([win::TEMP, "/grant:r", &format!("*{sid}:(OI)(CI)F")]))?;
    win::checked(win::system_tool("icacls.exe")?.args([win::TEMP, "/setowner", &format!("*{sid}")]))?;
    fs::write(win::READY, b"ready")?;
    win::checked(win::system_tool("icacls.exe")?.args([win::READY, "/grant:r", &format!("*{sid}:(R)")]))?;
    loop {
        if let Some(status) = child.try_wait()? { return Err(format!("memefs exited: {status}").into()); }
        fs::write(win::READY, b"ready")?;
        thread::sleep(Duration::from_secs(2));
    }
}

use crate::windows::{self as win, Result};
use std::{env, fs, os::windows::process::CommandExt, path::Path, process::{Command, Stdio}, thread, time::{Duration, Instant}};

pub fn run(sid: &str) -> Result<()> {
    win::require_admin()?;
    if !win::valid_sid(sid) || sid == "S-1-5-18" { return Err("Invalid interactive user SID".into()); }
    let config = crate::settings::load()?;
    let root = config.root();
    if Path::new(&root).try_exists()? { return Err(format!("{root} is already mounted; refusing to replace it").into()); }
    let exe = env::current_exe()?.with_file_name("memefs-x64.exe");
    let sddl = format!("O:SYG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;FRFX;;;{sid})");
    let size = config.ram_bytes().to_string();
    let mount_point = config.mount_point();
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
        win::checked(win::system_tool("icacls.exe")?.arg(dir).args(["/setowner", &format!("*{sid}")]))?;
    }
    fs::write(&ready, b"ready")?;
    win::checked(win::system_tool("icacls.exe")?.arg(&ready).args(["/grant:r", &format!("*{sid}:(R)")]))?;
    loop {
        if let Some(status) = child.try_wait()? { return Err(format!("memefs exited: {status}").into()); }
        fs::write(&ready, b"ready")?;
        thread::sleep(Duration::from_secs(2));
    }
}

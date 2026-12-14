use crate::{watchdog, windows::{self as win, Result}};
use ramdisk::schedule::task_xml;
use std::{env, fs, path::{Path, PathBuf}, process::Output, thread, time::{Duration, Instant}};
const MOUNT_TASK: &str = "RAMDisk";
const WATCH_TASK: &str = "RAMDisk-Watchdog";

fn sch(args: &[&str]) -> Result<Output> { win::checked(win::system_tool("schtasks.exe")?.args(args)) }
fn exists(name: &str) -> Result<bool> { Ok(win::system_tool("schtasks.exe")?.args(["/Query", "/TN", name]).output()?.status.success()) }
fn task_end(name: &str) { let _ = sch(&["/End", "/TN", name]); }
fn install_dir() -> Result<PathBuf> {
    let base = env::var_os("ProgramW6432").or_else(|| env::var_os("ProgramFiles")).ok_or("Program Files path missing")?;
    Ok(PathBuf::from(base).join("RAMDisk"))
}
pub fn install(backend: &Path) -> Result<()> {
    win::require_admin()?;
    win::require_user()?;
    let sid = win::user_sid()?;
    if !backend.is_file() { return Err(format!("memefs not found: {}", backend.display()).into()); }
    // Refuse to replace an active mount: its volatile data may still be needed.
    if Path::new(win::ROOT).try_exists()? { return Err("R: is already mounted. Stop previous tasks first.".into()); }
    if exists(MOUNT_TASK)? || exists(WATCH_TASK)? { return Err("Old RAMDisk tasks exist. Remove them with ramdisk uninstall before installing.".into()); }
    let dir = install_dir()?;
    if dir.exists() { return Err(format!("Installation directory already exists: {}. Inspect and remove it manually before reinstalling.", dir.display()).into()); }
    fs::create_dir(&dir)?;
    // Restrict writes to SYSTEM and Administrators. Users can run the monitor.
    win::checked(win::system_tool("icacls.exe")?.arg(&dir).args(["/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-5-32-545:(OI)(CI)RX", &format!("*{sid}:(OI)(CI)RX")]))?;
    let exe = dir.join("ramdisk.exe");
    fs::copy(env::current_exe()?, &exe)?;
    fs::copy(backend, dir.join("memefs-x64.exe"))?;
    let mount_xml = dir.join("mount-task.xml");
    let watch_xml = dir.join("watch-task.xml");
    fs::write(&mount_xml, task_xml(&exe, &sid, true))?;
    fs::write(&watch_xml, task_xml(&exe, &sid, false))?;
    let result = (|| -> Result<()> {
        win::checked(win::system_tool("schtasks.exe")?.args(["/Create", "/TN", MOUNT_TASK, "/XML"]).arg(&mount_xml).args(["/RU", "SYSTEM"]))?;
        win::checked(win::system_tool("schtasks.exe")?.args(["/Create", "/TN", WATCH_TASK, "/XML"]).arg(&watch_xml))?;
        start()
    })();
    if let Err(error) = result {
        eprintln!("Installation incomplete: {error}. Run ramdisk uninstall before retrying.");
        return Err(error);
    }
    println!("Installed for SID {sid}: {}", dir.display());
    Ok(())
}
pub fn start() -> Result<()> {
    win::require_admin()?;
    sch(&["/Run", "/TN", MOUNT_TASK])?;
    sch(&["/Run", "/TN", WATCH_TASK])?;
    Ok(())
}
pub fn stop() -> Result<()> {
    win::require_admin()?;
    // Leave the user watchdog running so it detects the loss and notifies.
    sch(&["/End", "/TN", MOUNT_TASK])?;
    Ok(())
}
pub fn uninstall() -> Result<()> {
    win::require_admin()?;
    win::require_user()?;
    // Stop the watchdog first so it cannot overwrite the explicit restore.
    if exists(WATCH_TASK)? {
        sch(&["/Change", "/TN", WATCH_TASK, "/DISABLE"])?;
        task_end(WATCH_TASK);
        sch(&["/Delete", "/TN", WATCH_TASK, "/F"])?;
    }
    watchdog::restore()?;
    if exists(MOUNT_TASK)? {
        sch(&["/Change", "/TN", MOUNT_TASK, "/DISABLE"])?;
        task_end(MOUNT_TASK);
        sch(&["/Delete", "/TN", MOUNT_TASK, "/F"])?;
    }
    let until = Instant::now() + Duration::from_secs(10);
    while Path::new(win::ROOT).try_exists()? && Instant::now() < until { thread::sleep(Duration::from_millis(250)); }
    if Path::new(win::ROOT).try_exists()? { eprintln!("R: still mounted. Stop any previous memefs instance manually; do not terminate an unrelated drive."); }
    println!("Tasks removed; original Windows TEMP/TMP settings restored where unchanged. Installed files, if present, remain in {}", install_dir()?.display());
    Ok(())
}
pub fn status() -> Result<()> {
    for name in [MOUNT_TASK, WATCH_TASK] {
        match sch(&["/Query", "/TN", name, "/FO", "LIST", "/V"]) {
            Ok(out) => println!("{}", String::from_utf8_lossy(&out.stdout)),
            Err(error) => eprintln!("{error}"),
        }
    }
    for key in ["TEMP", "TMP"] {
        let out = win::checked(win::system_tool("reg.exe")?.args(["query", r"HKCU\Environment", "/v", key]))?;
        println!("{}", String::from_utf8_lossy(&out.stdout));
    }
    Ok(())
}

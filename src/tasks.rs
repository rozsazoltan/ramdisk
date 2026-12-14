use crate::{settings, watchdog, windows::{self as win, Result}};
use ramdisk::{config::Config, schedule::task_xml};
use std::{env, fs, path::{Path, PathBuf}, process::Output, thread, time::{Duration, Instant}};
const MOUNT_TASK: &str = "RAMDisk";
const WATCH_TASK: &str = "RAMDisk-Watchdog";

fn sch(args: &[&str]) -> Result<Output> { win::checked(win::system_tool("schtasks.exe")?.args(args)) }
fn exists(name: &str) -> Result<bool> { Ok(win::system_tool("schtasks.exe")?.args(["/Query", "/TN", name]).output()?.status.success()) }
fn task_end(name: &str) { let _ = sch(&["/End", "/TN", name]); }
pub fn install_dir() -> Result<PathBuf> {
    let base = env::var_os("ProgramW6432").or_else(|| env::var_os("ProgramFiles")).ok_or("Program Files path missing")?;
    Ok(PathBuf::from(base).join("RAMDisk"))
}
pub fn tasks_exist() -> Result<bool> { Ok(exists(MOUNT_TASK)? || exists(WATCH_TASK)?) }
fn create_tasks(config: &Config) -> Result<()> {
    let sid = win::user_sid()?;
    let dir = install_dir()?;
    let exe = dir.join("ramdisk.exe");
    if !exe.is_file() { return Err(format!("Installed executable not found: {}", exe.display()).into()); }
    let mount_xml = dir.join("mount-task.xml");
    let watch_xml = dir.join("watch-task.xml");
    fs::write(&mount_xml, task_xml(&exe, &sid, true, config.autostart))?;
    fs::write(&watch_xml, task_xml(&exe, &sid, false, config.autostart))?;
    let result = (|| -> Result<()> {
        win::checked(win::system_tool("schtasks.exe")?.args(["/Create", "/TN", MOUNT_TASK, "/XML"]).arg(&mount_xml).args(["/RU", "SYSTEM"]))?;
        win::checked(win::system_tool("schtasks.exe")?.args(["/Create", "/TN", WATCH_TASK, "/XML"]).arg(&watch_xml))?;
        Ok(())
    })();
    if let Err(error) = result {
        task_end(MOUNT_TASK);
        let _ = sch(&["/Delete", "/TN", MOUNT_TASK, "/F"]);
        task_end(WATCH_TASK);
        let _ = sch(&["/Delete", "/TN", WATCH_TASK, "/F"]);
        return Err(error);
    }
    Ok(())
}
pub fn register_tasks(config: &Config) -> Result<()> {
    win::require_admin()?;
    win::require_user()?;
    create_tasks(config)
}
pub fn install(backend: &Path) -> Result<()> {
    win::require_admin()?;
    win::require_user()?;
    let sid = win::user_sid()?;
    let config = settings::load()?;
    if !backend.is_file() { return Err(format!("memefs not found: {}", backend.display()).into()); }
    // Refuse to replace an active mount: its volatile data may still be needed.
    let root = config.root();
    if Path::new(&root).try_exists()? { return Err(format!("{root} is already mounted. Stop previous tasks first.").into()); }
    if tasks_exist()? { return Err("Old RAMDisk tasks exist. Remove them with ramdisk uninstall before installing.".into()); }
    let dir = install_dir()?;
    if dir.exists() { return Err(format!("Installation directory already exists: {}. Inspect and remove it manually before reinstalling.", dir.display()).into()); }
    fs::create_dir(&dir)?;
    // Restrict writes to SYSTEM and Administrators. Users can run the monitor.
    win::checked(win::system_tool("icacls.exe")?.arg(&dir).args(["/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-5-32-545:(OI)(CI)RX", &format!("*{sid}:(OI)(CI)RX")]))?;
    let exe = dir.join("ramdisk.exe");
    fs::copy(env::current_exe()?, &exe)?;
    fs::copy(backend, dir.join("memefs-x64.exe"))?;
    settings::save(&config)?;
    let result = (|| -> Result<()> {
        create_tasks(&config)?;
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
pub fn stop_and_remove_restoring(config: &Config) -> Result<()> {
    win::require_admin()?;
    win::require_user()?;
    // Stop the watchdog first so it cannot overwrite the explicit restore.
    if exists(WATCH_TASK)? {
        sch(&["/Change", "/TN", WATCH_TASK, "/DISABLE"])?;
        task_end(WATCH_TASK);
        sch(&["/Delete", "/TN", WATCH_TASK, "/F"])?;
    }
    watchdog::restore_with(&config.temp_dir())?;
    if exists(MOUNT_TASK)? {
        sch(&["/Change", "/TN", MOUNT_TASK, "/DISABLE"])?;
        task_end(MOUNT_TASK);
        sch(&["/Delete", "/TN", MOUNT_TASK, "/F"])?;
    }
    let root = config.root();
    let until = Instant::now() + Duration::from_secs(10);
    while Path::new(&root).try_exists()? && Instant::now() < until { thread::sleep(Duration::from_millis(250)); }
    if Path::new(&root).try_exists()? { return Err(format!("{root} is still mounted. Stop any previous memefs instance manually; do not terminate an unrelated drive.").into()); }
    Ok(())
}
pub fn uninstall() -> Result<()> {
    let config = settings::load()?;
    stop_and_remove_restoring(&config)?;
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

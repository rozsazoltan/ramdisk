use crate::{
    runtime,
    settings,
    watchdog,
    windows::{self as win, Result},
};
use ramdisk::{config::Config, schedule::task_xml};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
    thread,
    time::{Duration, Instant},
};
const MOUNT_TASK: &str = "RAMDisk";
const WATCH_TASK: &str = "RAMDisk-Watchdog";

fn sch(args: &[&str]) -> Result<Output> {
    win::checked(win::system_tool("schtasks.exe")?.args(args))
}
fn exists(name: &str) -> Result<bool> {
    if win::system_tool("schtasks.exe")?
        .args(["/Query", "/TN", name])
        .output()?
        .status
        .success()
    {
        return Ok(true);
    }
    // A SYSTEM-owned task can deny schtasks queries to standard users while
    // its task file remains present.
    let path = win::windows_directory()?.join("System32").join("Tasks").join(name);
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Ok(true),
        Err(_) => Ok(false),
    }
}
fn task_end(name: &str) {
    let _ = sch(&["/End", "/TN", name]);
}

pub fn install_dir() -> Result<PathBuf> {
    runtime::app_dir()
}

pub fn runtime_dir() -> Result<PathBuf> {
    runtime::runtime_dir()
}

pub fn managed_backend() -> Result<PathBuf> {
    runtime::installed_backend_path()
}

pub fn runtime_present() -> bool {
    runtime::runtime_present()
}

pub fn runtime_ready() -> bool {
    runtime::runtime_ready()
}

pub fn tasks_exist() -> Result<bool> {
    Ok(exists(MOUNT_TASK)? || exists(WATCH_TASK)?)
}

pub fn both_tasks_exist() -> Result<bool> {
    Ok(exists(MOUNT_TASK)? && exists(WATCH_TASK)?)
}

fn create_tasks(config: &Config) -> Result<()> {
    let sid = win::user_sid()?;
    let app_dir = runtime::app_dir()?;
    let dir = runtime::runtime_dir_for(&app_dir);
    runtime::validate_runtime_dir(&app_dir)?;
    let exe = dir.join("ramdisk.exe");
    if !exe.is_file() {
        return Err(format!("Installed executable not found: {}", exe.display()).into());
    }
    let mount_xml = dir.join("mount-task.xml");
    let watch_xml = dir.join("watch-task.xml");
    for (path, mount) in [(&mount_xml, true), (&watch_xml, false)] {
        let xml = task_xml(&exe, &sid, mount, config.autostart);
        let bytes: Vec<u8> = std::iter::once(0xfeff)
            .chain(xml.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(path, bytes)?;
    }
    let mut scheduler = win::system_tool("schtasks.exe")?;
    let mut watcher = win::system_tool("schtasks.exe")?;
    win::checked(
        scheduler
            .args(["/Create", "/TN", MOUNT_TASK, "/XML"])
            .arg(&mount_xml)
            .args(["/RU", "SYSTEM"]),
    )?;
    if let Err(error) = win::checked(watcher.args(["/Create", "/TN", WATCH_TASK, "/XML"]).arg(&watch_xml))
    {
        // Only roll back the task created by this invocation.
        task_end(MOUNT_TASK);
        sch(&["/Delete", "/TN", MOUNT_TASK, "/F"])
            .map_err(|cleanup| format!("{error}; mount task cleanup failed: {cleanup}"))?;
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
    let app_dir = runtime::app_dir()?;
    let root_exe = runtime::controller_exe_for(&app_dir);
    if !root_exe.is_file() {
        return Err(format!("Controller executable not found: {}", root_exe.display()).into());
    }
    let config = settings::load()?;
    crate::redirects::validate_config(&config)?;
    if !backend.is_file() {
        return Err(format!("memefs not found: {}", backend.display()).into());
    }
    // Refuse to replace an active mount: its volatile data may still be needed.
    let root = config.root();
    if Path::new(&root).try_exists()? {
        return Err(format!("{root} is already mounted. Stop previous tasks first.").into());
    }
    // Validate every input before stopping existing tasks or touching the runtime.
    runtime::prepare_app_dir(&app_dir, &root_exe)?;
    runtime::validate_runtime_dir(&app_dir)?;
    crate::dependencies::winfsp_status()?;
    let backend_bytes = crate::dependencies::read_memfs_verified(backend)?;
    let winfsp_dll = crate::dependencies::read_winfsp_dll_verified()?;
    let exe_bytes = fs::read(&root_exe)?;

    if tasks_exist()? {
        stop_and_remove_restoring(&config)?;
    }
    if Path::new(&root).try_exists()? {
        return Err(format!("{root} is already mounted. Stop previous tasks first.").into());
    }
    runtime::ensure_runtime_dir(&app_dir)?;
    runtime::write_runtime_manifest(&app_dir)?;
    runtime::write_runtime_exe(&app_dir, &exe_bytes)?;
    runtime::write_runtime_backend(&app_dir, &backend_bytes)?;
    runtime::write_runtime_winfsp_dll(&app_dir, &winfsp_dll)?;
    settings::save(&config)?;
    let result = (|| -> Result<()> {
        create_tasks(&config)?;
        start()
    })();
    if let Err(error) = result {
        return Err(format!(
            "Installation incomplete: {error}\nRun Install RAMDisk again to repair the protected runtime."
        )
        .into());
    }
    println!(
        "Installed for SID {sid}: {}",
        runtime::runtime_dir_for(&app_dir).display()
    );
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
    let config = settings::load().ok();
    let session = config.as_ref().and_then(crate::statistics::snapshot);
    // Leave the user watchdog running so it detects the loss and notifies.
    sch(&["/End", "/TN", MOUNT_TASK])?;
    if let Some(session) = session {
        println!("{}", session.summary());
        if config.is_some_and(|c| c.statistics_csv) {
            crate::statistics::append_csv(session)
                .map_err(|e| format!("Stop requested, but statistics.csv could not be updated: {e}"))?;
        }
    }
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
    while Path::new(&root).try_exists()? && Instant::now() < until {
        thread::sleep(Duration::from_millis(250));
    }
    if Path::new(&root).try_exists()? {
        return Err(format!("{root} is still mounted. Stop any previous memefs instance manually; do not terminate an unrelated drive.").into());
    }
    let restored = crate::redirects::restore_all(config);
    if !restored.is_ok() {
        return Err(restored.describe_restore().into());
    }
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let config = settings::load()?;
    stop_and_remove_restoring(&config)?;
    println!(
        "Tasks removed; original Windows TEMP/TMP settings restored where unchanged. Installed files, if present, remain in {}",
        runtime_dir()?.display()
    );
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
        let out = win::checked(
            win::system_tool("reg.exe")?.args(["query", r"HKCU\Environment", "/v", key]),
        )?;
        println!("{}", String::from_utf8_lossy(&out.stdout));
    }
    Ok(())
}

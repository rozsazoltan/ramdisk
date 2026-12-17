use crate::{
    runtime,
    settings,
    watchdog,
    windows::{self as win, Result},
};
use ramdisk::{config::Config, schedule::{next_daily_boundary, task_xml, temporary_gui_task_xml, update_task_xml}};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
    thread,
    time::{Duration, Instant},
};
const MOUNT_TASK: &str = "RAMDisk";
const WATCH_TASK: &str = "RAMDisk-Watchdog";
const UPDATE_TASK: &str = "RAMDisk-Update";
const GUI_LAUNCH_TASK: &str = "RAMDisk-LaunchGUI";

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
fn write_utf16_xml(path: &Path, xml: &str) -> Result<()> {
    let bytes: Vec<u8> = std::iter::once(0xfeff)
        .chain(xml.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(path, bytes)?;
    Ok(())
}
fn remove_task(name: &str) -> Result<()> {
    if exists(name)? {
        let _ = sch(&["/Change", "/TN", name, "/DISABLE"]);
        task_end(name);
        sch(&["/Delete", "/TN", name, "/F"])?;
    }
    Ok(())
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
    Ok(exists(MOUNT_TASK)? || exists(WATCH_TASK)? || exists(UPDATE_TASK)?)
}

pub fn install_tasks_exist() -> Result<bool> {
    Ok(exists(MOUNT_TASK)? && exists(WATCH_TASK)?)
}

pub fn both_tasks_exist() -> Result<bool> {
    Ok(install_tasks_exist()? && exists(UPDATE_TASK)?)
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
    let update_xml = dir.join("update-task.xml");
    write_utf16_xml(&mount_xml, &task_xml(&exe, &sid, true, config.autostart))?;
    write_utf16_xml(&watch_xml, &task_xml(&exe, &sid, false, config.autostart))?;
    let boundary = next_daily_boundary(4, win::local_date_time());
    write_utf16_xml(&update_xml, &update_task_xml(&exe, &boundary))?;
    // Only roll back tasks created by this invocation.
    win::checked(
        win::system_tool("schtasks.exe")?
            .args(["/Create", "/TN", MOUNT_TASK, "/XML"])
            .arg(&mount_xml)
            .args(["/RU", "SYSTEM"]),
    )?;
    if let Err(error) = win::checked(
        win::system_tool("schtasks.exe")?
            .args(["/Create", "/TN", WATCH_TASK, "/XML"])
            .arg(&watch_xml),
    ) {
        task_end(MOUNT_TASK);
        sch(&["/Delete", "/TN", MOUNT_TASK, "/F"])
            .map_err(|cleanup| format!("{error}; mount task cleanup failed: {cleanup}"))?;
        return Err(error);
    }
    if let Err(error) = win::checked(
        win::system_tool("schtasks.exe")?
            .args(["/Create", "/TN", UPDATE_TASK, "/XML"])
            .arg(&update_xml)
            .args(["/RU", "SYSTEM"]),
    ) {
        task_end(WATCH_TASK);
        let _ = sch(&["/Delete", "/TN", WATCH_TASK, "/F"]);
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
    let mut config = settings::load()?;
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
        config.pending_redirect_restore.clear();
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

fn wait_for_unmount(root: &str) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(10);
    while Path::new(root).try_exists()? && Instant::now() < until {
        thread::sleep(Duration::from_millis(50));
    }
    if Path::new(root).try_exists()? {
        return Err(format!("{root} is still mounted. Stop any previous memefs instance manually; do not terminate an unrelated drive.").into());
    }
    Ok(())
}

fn restore_folders_after_stop(config: &Config) -> Result<()> {
    let restore_folders = crate::redirects::folders_to_restore(config);
    if !restore_folders.is_empty() {
        let mut pending_config = config.clone();
        pending_config.pending_redirect_restore = restore_folders.clone();
        if let Err(error) = crate::settings::save(&pending_config) {
            crate::watchdog::log(&format!("Cannot persist pending restore state: {error}"));
        }
    }
    let restored = crate::redirects::restore_all(config);
    for event in &restored.events {
        crate::watchdog::log(event);
    }
    if !restored.is_ok() {
        let mut updated = config.clone();
        crate::redirect_state::set_pending_from_failures(
            &mut updated.pending_redirect_restore,
            &restored.failed_folders,
        );
        if let Err(error) = updated.validate() {
            crate::watchdog::log(&format!("Cannot validate pending restore state: {error}"));
        } else if let Err(error) = crate::settings::save(&updated) {
            crate::watchdog::log(&format!("Cannot save pending restore state: {error}"));
        }
        if let Err(error) = crate::redirect_state::save_current(
            &updated.pending_redirect_restore,
            &restored.errors,
        ) {
            crate::watchdog::log(&format!("Cannot save redirect restore state: {error}"));
        }
        return Err(restored.describe_restore().into());
    }
    if !restore_folders.is_empty() {
        let mut updated = config.clone();
        updated.pending_redirect_restore.clear();
        crate::settings::save(&updated)?;
    }
    if let Err(error) = crate::redirect_state::save_current(&[], &[]) {
        crate::watchdog::log(&format!("Cannot save redirect restore state: {error}"));
    }
    Ok(())
}

pub fn stop_and_remove_restoring(config: &Config) -> Result<()> {
    win::require_admin()?;
    win::require_user()?;
    // Stop the watchdog first so it cannot overwrite the explicit restore.
    remove_task(UPDATE_TASK)?;
    remove_task(WATCH_TASK)?;
    watchdog::restore_with(&config.temp_dir())?;
    remove_task(MOUNT_TASK)?;
    wait_for_unmount(&config.root())?;
    restore_folders_after_stop(config)
}

pub fn stop_for_update(config: &Config) -> Result<()> {
    win::require_admin()?;
    win::require_user()?;
    let _ = sch(&["/Change", "/TN", WATCH_TASK, "/DISABLE"]);
    task_end(WATCH_TASK);
    watchdog::restore_with(&config.temp_dir())?;
    let _ = sch(&["/Change", "/TN", MOUNT_TASK, "/DISABLE"]);
    task_end(MOUNT_TASK);
    wait_for_unmount(&config.root())?;
    restore_folders_after_stop(config)
}

pub fn resume_tasks_after_update(was_mounted: bool) -> Result<()> {
    let _ = sch(&["/Change", "/TN", WATCH_TASK, "/ENABLE"]);
    let _ = sch(&["/Change", "/TN", MOUNT_TASK, "/ENABLE"]);
    if was_mounted {
        start()?;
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
    for name in [MOUNT_TASK, WATCH_TASK, UPDATE_TASK] {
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

pub(crate) fn end_watchdog_for_update() {
    if exists(WATCH_TASK).unwrap_or(false) {
        task_end(WATCH_TASK);
    }
}

pub(crate) fn ensure_update_task_for(app_dir: &Path) -> Result<()> {
    let dir = runtime::runtime_dir_for(app_dir);
    let exe = dir.join("ramdisk.exe");
    if !exe.is_file() {
        return Err(format!("Installed executable not found: {}", exe.display()).into());
    }
    validate_runtime_for_update(app_dir)?;
    if exists(UPDATE_TASK)? {
        return Ok(());
    }
    let update_xml = dir.join("update-task.xml");
    let boundary = next_daily_boundary(4, win::local_date_time());
    write_utf16_xml(&update_xml, &update_task_xml(&exe, &boundary))?;
    win::checked(
        win::system_tool("schtasks.exe")?
            .args(["/Create", "/TN", UPDATE_TASK, "/XML"])
            .arg(&update_xml)
            .args(["/RU", "SYSTEM"]),
    )?;
    Ok(())
}

fn validate_runtime_for_update(app_dir: &Path) -> Result<()> {
    runtime::prepare_app_dir(app_dir, &runtime::controller_exe_for(app_dir))
}

pub(crate) fn restart_tasks_after_update(restart_watchdog: bool) -> Result<()> {
    win::checked(win::system_tool("schtasks.exe")?.args(["/Run", "/TN", MOUNT_TASK]))?;
    if restart_watchdog {
        let _ = win::system_tool("schtasks.exe")?
            .args(["/Run", "/TN", WATCH_TASK])
            .output();
    }
    Ok(())
}

pub(crate) fn launch_gui_as_user(app_dir: &Path, sid: &str) -> Result<()> {
    win::require_admin()?;
    if !win::valid_sid(sid) || sid == "S-1-5-18" {
        return Err("Invalid interactive user SID for GUI relaunch".into());
    }
    let root_exe = runtime::controller_exe_for(app_dir);
    if !root_exe.is_file() {
        return Err(format!("Controller executable not found: {}", root_exe.display()).into());
    }
    let dir = runtime::program_data()?.join("RAMDisk").join("update");
    runtime::ensure_protected_dir(&runtime::program_data()?.join("RAMDisk"))?;
    runtime::ensure_protected_dir(&dir)?;
    let xml_path = dir.join("launch-gui.xml");
    write_utf16_xml(&xml_path, &temporary_gui_task_xml(&root_exe, sid))?;
    let _ = sch(&["/Delete", "/TN", GUI_LAUNCH_TASK, "/F"]);
    win::checked(
        win::system_tool("schtasks.exe")?
            .args(["/Create", "/TN", GUI_LAUNCH_TASK, "/XML"])
            .arg(&xml_path),
    )?;
    let run = win::checked(win::system_tool("schtasks.exe")?.args(["/Run", "/TN", GUI_LAUNCH_TASK]));
    if let Err(error) = run {
        let _ = sch(&["/Delete", "/TN", GUI_LAUNCH_TASK, "/F"]);
        let _ = fs::remove_file(&xml_path);
        return Err(error);
    }
    thread::sleep(Duration::from_millis(800));
    let _ = sch(&["/Delete", "/TN", GUI_LAUNCH_TASK, "/F"]);
    let _ = fs::remove_file(&xml_path);
    Ok(())
}

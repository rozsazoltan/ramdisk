use crate::{tasks, windows as win};
use ramdisk::config::Config;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub fn data_dir() -> PathBuf {
    PathBuf::from(env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into()))
        .join("RAMDisk")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn load() -> win::Result<Config> {
    Ok(Config::load(&config_path())?)
}

pub fn save(config: &Config) -> win::Result<()> {
    let dir = data_dir();
    if !dir.exists() {
        fs::create_dir_all(&dir)?;
        win::checked(win::system_tool("icacls.exe")?.arg(&dir).args([
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
            "*S-1-5-32-545:(OI)(CI)RX",
        ]))?;
    }
    Ok(config.save(&config_path())?)
}

fn system_drive() -> Option<char> {
    env::var("SystemDrive")
        .ok()
        .and_then(|value| value.chars().next())
        .map(|value| value.to_ascii_uppercase())
}

fn ensure_drive_free(config: &Config) -> win::Result<()> {
    if system_drive() == Some(config.drive_letter) {
        return Err("The Windows system drive cannot be used for the RAM disk".into());
    }
    if Path::new(&config.root()).try_exists()? {
        return Err(format!(
            "{} is already in use. Choose another drive letter.",
            config.root()
        )
        .into());
    }
    Ok(())
}

pub fn print() -> win::Result<()> {
    let config = load()?;
    println!("{}", serde_json::to_string_pretty(&config)?);
    Ok(())
}

// Privileged helper invoked by the GUI with a config file from the user's profile.
pub fn apply_file(incoming: &Path) -> win::Result<()> {
    win::require_admin()?;
    if !incoming.is_file() {
        return Err("Settings file not found".into());
    }
    let mut new_config = Config::load(incoming)?;
    new_config.normalize();
    new_config.validate()?;
    let old_config = load()?;
    if system_drive() == Some(new_config.drive_letter) {
        return Err("The Windows system drive cannot be used for the RAM disk".into());
    }
    if new_config.drive_letter != old_config.drive_letter
        && Path::new(&new_config.root()).try_exists()?
    {
        return Err(format!(
            "{} is already in use. Choose another drive letter.",
            new_config.root()
        )
        .into());
    }
    let had_tasks = tasks::tasks_exist()?;
    if had_tasks {
        tasks::stop_and_remove_restoring(&old_config)?;
    }
    ensure_drive_free(&new_config)?;
    save(&new_config)?;
    if had_tasks {
        tasks::register_tasks(&new_config)?;
        println!("Settings saved. RAMDisk was stopped; start it to apply the new settings.");
    } else {
        println!("Settings saved.");
    }
    Ok(())
}

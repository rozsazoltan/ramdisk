use crate::{runtime, tasks, windows as win};
use ramdisk::config::Config;
use std::path::{Path, PathBuf};

pub fn data_dir() -> win::Result<PathBuf> {
    Ok(runtime::program_data()?.join("RAMDisk"))
}

pub fn config_path() -> win::Result<PathBuf> {
    Ok(data_dir()?.join("config.json"))
}

pub fn load() -> win::Result<Config> {
    let path = config_path()?;
    if path.try_exists()? {
        runtime::verify_existing_file(&path, false)?;
    }
    Ok(Config::load(&path)?)
}

pub fn save(config: &Config) -> win::Result<()> {
    let dir = data_dir()?;
    runtime::ensure_protected_dir(&dir)?;
    let path = config_path()?;
    config.save(&path)?;
    runtime::protect_existing_file(&path)?;
    Ok(())
}

fn system_drive() -> Option<char> {
    win::system_drive()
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
    win::require_user()?;
    if !incoming.is_file() {
        return Err("Settings file not found".into());
    }
    let mut new_config = Config::load(incoming)?;
    new_config.normalize();
    new_config.validate()?;
    crate::redirects::validate_config(&new_config)?;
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

use crate::{runtime, tasks, windows as win};
use ramdisk::config::{same_redirect_folder, Config};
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

fn removed_folders(old: &Config, new: &Config) -> Vec<String> {
    old.redirect_folders
        .iter()
        .filter(|folder| {
            !new.redirect_folders
                .iter()
                .any(|active| same_redirect_folder(active, folder))
        })
        .cloned()
        .collect()
}

fn pending_restores(old: &Config, new: &Config) -> Vec<String> {
    let mut pending = old.pending_redirect_restore.clone();
    for folder in removed_folders(old, new) {
        if !pending
            .iter()
            .any(|existing| same_redirect_folder(existing, &folder))
        {
            pending.push(folder);
        }
    }
    pending.retain(|folder| {
        !new.redirect_folders
            .iter()
            .any(|active| same_redirect_folder(active, folder))
    });
    pending
}

// Privileged helper invoked by the GUI with a config file from the user's profile.
pub fn apply_file(incoming: &Path) -> win::Result<()> {
    win::require_admin()?;
    win::require_user()?;
    if !incoming.is_file() {
        return Err("Settings file not found".into());
    }
    let mut new_config = Config::load(incoming)?;
    new_config.pending_redirect_restore.clear();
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
    let folders_only = old_config.differs_only_in_redirect_folders(&new_config);
    let had_tasks = tasks::tasks_exist()?;
    if folders_only {
        new_config.pending_redirect_restore = pending_restores(&old_config, &new_config);
    } else if had_tasks {
        tasks::stop_and_remove_restoring(&old_config)?;
    } else {
        new_config.pending_redirect_restore = pending_restores(&old_config, &new_config);
        if old_config.drive_letter != new_config.drive_letter
            && !new_config.pending_redirect_restore.is_empty()
        {
            return Err(
                "Cannot change the RAM disk drive while folder restores are pending".into(),
            );
        }
    }
    new_config.validate()?;
    crate::redirects::validate_config(&new_config)?;
    if !folders_only {
        ensure_drive_free(&new_config)?;
    }
    save(&new_config)?;
    if had_tasks {
        if folders_only {
            println!("Folder settings saved. The watchdog will reconcile them without stopping the RAM disk.");
        } else {
            tasks::register_tasks(&new_config)?;
            println!("Settings saved. RAMDisk was stopped; start it to apply the new settings.");
        }
    } else {
        println!("Settings saved.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_restores_keep_prior_and_removed_but_drop_reselected_folders() {
        let old = Config {
            redirect_folders: vec![r"C:\Remove".into()],
            pending_redirect_restore: vec![r"E:\Pending".into(), r"C:\Reselect".into()],
            ..Config::default()
        };
        let new = Config {
            redirect_folders: vec![r"c:\reselect\".into(), r"D:\New".into()],
            ..old.clone()
        };
        assert_eq!(
            pending_restores(&old, &new),
            vec![r"E:\Pending".to_string(), r"C:\Remove".to_string()]
        );
    }
}

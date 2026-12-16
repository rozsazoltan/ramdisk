use crate::{
    settings,
    windows::{self as win, Result},
};
use ramdisk::config::{normalize_redirect_folder, same_redirect_folder, Config};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const STATE_FILE: &str = "redirect-state.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RedirectState {
    pub schema: u32,
    pub pending_redirect_restore: Vec<String>,
    pub last_errors: Vec<String>,
}

pub fn current_user_path() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|base| base.join("RAMDisk").join(STATE_FILE))
}

pub fn path_for_sid(sid: &str) -> Result<PathBuf> {
    Ok(win::profile_dir_for_sid(sid)?
        .join("AppData")
        .join("Local")
        .join("RAMDisk")
        .join(STATE_FILE))
}

fn normalized_pending(paths: &[String]) -> Vec<String> {
    let mut pending = Vec::new();
    for path in paths {
        let Ok(normalized) = normalize_redirect_folder(path) else {
            continue;
        };
        if !pending
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&normalized))
        {
            pending.push(normalized);
        }
    }
    pending
}

pub fn load_path(path: &Path) -> Option<RedirectState> {
    let text = fs::read_to_string(path).ok()?;
    let state: RedirectState = serde_json::from_str(&text).ok()?;
    if state.schema != 1 {
        return None;
    }
    Some(RedirectState {
        schema: 1,
        pending_redirect_restore: normalized_pending(&state.pending_redirect_restore),
        last_errors: state.last_errors,
    })
}

pub fn save_path(path: &Path, pending: &[String], errors: &[String]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let state = RedirectState {
        schema: 1,
        pending_redirect_restore: normalized_pending(pending),
        last_errors: errors.to_vec(),
    };
    let mut json = serde_json::to_string_pretty(&state)?;
    json.push('\n');
    let temporary = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&temporary, json)?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    Ok(())
}

pub fn save_current(pending: &[String], errors: &[String]) -> Result<()> {
    let path = current_user_path().ok_or("LOCALAPPDATA is not available")?;
    save_path(&path, pending, errors)
}

pub fn clear_for_sid(sid: &str) {
    if let Ok(path) = path_for_sid(sid) {
        let _ = fs::remove_file(path);
    }
}

pub fn set_pending_from_failures(pending: &mut Vec<String>, failed: &[String]) {
    *pending = normalized_pending(failed);
}

fn pending_allowed_by_config(config: &Config, pending: &[String]) -> Vec<String> {
    normalized_pending(pending)
        .into_iter()
        .filter(|folder| {
            config
                .redirect_folders
                .iter()
                .chain(&config.pending_redirect_restore)
                .any(|allowed| same_redirect_folder(allowed, folder))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn state_roundtrips_normalized_pending_and_rejects_unknown_schema() {
        let dir = std::env::temp_dir().join(format!(
            "ramdisk-redirect-state-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("redirect-state.json");
        save_path(
            &path,
            &[r"c:\cache\".into(), r"C:\CACHE".into(), r"relative".into()],
            &["one error".into()],
        )
        .unwrap();
        let state = load_path(&path).unwrap();
        assert_eq!(state.schema, 1);
        assert_eq!(state.pending_redirect_restore, vec![r"C:\cache".to_string()]);
        assert_eq!(state.last_errors, vec!["one error".to_string()]);
        fs::write(&path, r#"{"schema":2}"#).unwrap();
        assert!(load_path(&path).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_folders_replace_pending_and_restored_folders_are_removed() {
        let mut pending = vec![r"C:\Old".into(), r"D:\Old".into()];
        set_pending_from_failures(&mut pending, &[r"d:\Old\".into(), r"D:\Old".into()]);
        assert_eq!(pending, vec![r"D:\Old".to_string()]);
        set_pending_from_failures(&mut pending, &[]);
        assert!(pending.is_empty());
    }

    #[test]
    fn user_state_cannot_add_unconfigured_or_unsafe_pending_folders() {
        let config = Config {
            redirect_folders: vec![r"C:\Cache".into()],
            pending_redirect_restore: vec![r"D:\Removed".into()],
            ..Config::default()
        };
        assert_eq!(
            pending_allowed_by_config(
                &config,
                &[r"C:\Cache\".into(), r"D:\Removed".into(), r"C:\Windows\System32".into()]
            ),
            vec![r"C:\Cache".to_string(), r"D:\Removed".to_string()]
        );
    }
}

pub fn sync_config_pending(sid: &str) {
    let Ok(state_path) = path_for_sid(sid) else {
        return;
    };
    let Ok(config_path) = settings::config_path() else {
        return;
    };
    let Ok(state_time) = fs::metadata(&state_path).and_then(|meta| meta.modified()) else {
        return;
    };
    let Ok(config_time) = fs::metadata(&config_path).and_then(|meta| meta.modified()) else {
        return;
    };
    if state_time <= config_time {
        return;
    }
    let Some(state) = load_path(&state_path) else {
        return;
    };
    let Ok(mut config) = settings::load() else {
        return;
    };
    let pending = pending_allowed_by_config(&config, &state.pending_redirect_restore);
    if config.pending_redirect_restore == pending {
        return;
    }
    config.pending_redirect_restore = pending;
    if let Err(error) = crate::redirects::validate_config(&config) {
        crate::watchdog::log_for_sid(
            sid,
            &format!("Cannot sync pending restore state: {error}"),
        );
        return;
    }
    match settings::save(&config) {
        Ok(()) => crate::watchdog::log_for_sid(
            sid,
            &format!(
                "Pending restore state synced: {} folder(s)",
                config.pending_redirect_restore.len()
            ),
        ),
        Err(error) => crate::watchdog::log_for_sid(
            sid,
            &format!("Cannot save synced pending restore state: {error}"),
        ),
    }
}

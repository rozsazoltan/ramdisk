use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const DEFAULT_DRIVE: char = 'R';
pub const DEFAULT_FOLDER: &str = "Temp";
pub const DEFAULT_RAM_GIB: u32 = 8;
pub const MIN_RAM_GIB: u32 = 1;
pub const MAX_RAM_GIB: u32 = 128;
pub const MAX_FALLBACK_MESSAGE: usize = 500;
pub const MAX_REDIRECT_FOLDERS: usize = 32;
pub const MAX_REDIRECT_PATH: usize = 1024;
const MAX_PENDING_REDIRECT_RESTORES: usize = 256;

const RESERVED_FOLDERS: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub drive_letter: char,
    pub temp_folder: String,
    pub ram_gib: u32,
    pub autostart: bool,
    pub statistics_csv: bool,
    pub fallback_message: String,
    pub redirect_folders: Vec<String>,
    pub pending_redirect_restore: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            drive_letter: DEFAULT_DRIVE,
            temp_folder: DEFAULT_FOLDER.to_string(),
            ram_gib: DEFAULT_RAM_GIB,
            autostart: true,
            statistics_csv: false,
            fallback_message: String::new(),
            redirect_folders: Vec::new(),
            pending_redirect_restore: Vec::new(),
        }
    }
}

pub fn normalize_redirect_folder(input: &str) -> Result<String, String> {
    let trimmed = input.trim().replace('/', "\\");
    if trimmed.len() > MAX_REDIRECT_PATH {
        return Err(format!(
            "Redirect folder path cannot exceed {MAX_REDIRECT_PATH} characters"
        ));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
    {
        return Err(format!(
            "Redirect folder must be an absolute path with a drive letter: {input}"
        ));
    }
    let mut rest = &trimmed[3..];
    while let Some(stripped) = rest.strip_suffix('\\') {
        rest = stripped;
    }
    if rest.is_empty() {
        return Err("A drive root cannot be redirected".into());
    }
    let mut parts = Vec::new();
    for part in rest.split('\\') {
        if part.is_empty() {
            return Err(format!("Redirect folder contains an empty path component: {input}"));
        }
        if part == "." || part == ".." {
            return Err("Redirect folder cannot contain . or .. components".into());
        }
        if part.ends_with(' ') || part.ends_with('.') {
            return Err("Redirect folder names cannot end with a space or dot".into());
        }
        if part.chars().any(|c| {
            c < ' ' || c == '\x7f' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        }) {
            return Err("Redirect folder contains characters Windows does not allow in a file name".into());
        }
        let base = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
        if RESERVED_FOLDERS.contains(&base.as_str()) {
            return Err("Redirect folder uses a reserved Windows device name".into());
        }
        parts.push(part);
    }
    Ok(format!(
        "{}:\\{}",
        (bytes[0] as char).to_ascii_uppercase(),
        parts.join("\\")
    ))
}

pub fn same_redirect_folder(first: &str, second: &str) -> bool {
    match (normalize_redirect_folder(first), normalize_redirect_folder(second)) {
        (Ok(first), Ok(second)) => first.eq_ignore_ascii_case(&second),
        _ => false,
    }
}

fn redirect_paths_nested(first: &str, second: &str) -> bool {
    let first = first.to_ascii_lowercase();
    let second = second.to_ascii_lowercase();
    first == second
        || first.starts_with(&(second.clone() + "\\"))
        || second.starts_with(&(first + "\\"))
}

fn valid_folder(folder: &str) -> Result<(), String> {
    if folder.is_empty() || folder.len() > 128 {
        return Err("Temp folder must be 1-128 characters".into());
    }
    if folder != folder.trim() || folder.ends_with('.') {
        return Err("Temp folder cannot start or end with a space or end with a dot".into());
    }
    if folder == "." || folder == ".." {
        return Err("Temp folder must be a folder name, not a relative path".into());
    }
    if folder.chars().any(|c| {
        c < ' ' || c == '\x7f' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    }) {
        return Err("Temp folder contains characters Windows does not allow in a file name".into());
    }
    let base = folder.split('.').next().unwrap_or(folder).to_ascii_uppercase();
    if RESERVED_FOLDERS.contains(&base.as_str()) {
        return Err("Temp folder uses a reserved Windows device name".into());
    }
    Ok(())
}

impl Config {
    pub fn same_except_redirect_folders(&self, other: &Self) -> bool {
        let mut comparable = self.clone();
        comparable.redirect_folders = other.redirect_folders.clone();
        comparable.pending_redirect_restore = other.pending_redirect_restore.clone();
        comparable == *other
    }

    pub fn differs_only_in_redirect_folders(&self, other: &Self) -> bool {
        self.redirect_folders != other.redirect_folders && self.same_except_redirect_folders(other)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.drive_letter.is_ascii_uppercase() {
            return Err("Drive letter must be A-Z".into());
        }
        valid_folder(&self.temp_folder)?;
        if !(MIN_RAM_GIB..=MAX_RAM_GIB).contains(&self.ram_gib) {
            return Err(format!(
                "RAM size must be between {MIN_RAM_GIB} and {MAX_RAM_GIB} GiB"
            ));
        }
        if self.fallback_message.chars().count() > MAX_FALLBACK_MESSAGE {
            return Err(format!(
                "Fallback message cannot exceed {MAX_FALLBACK_MESSAGE} characters"
            ));
        }
        if self
            .fallback_message
            .chars()
            .any(|c| (c < ' ' && c != '\n' && c != '\t') || c == '\x7f')
        {
            return Err("Fallback message contains control characters".into());
        }
        if self.redirect_folders.len() > MAX_REDIRECT_FOLDERS {
            return Err(format!(
                "At most {MAX_REDIRECT_FOLDERS} folders can be redirected"
            ));
        }
        let mut normalized: Vec<String> = Vec::with_capacity(self.redirect_folders.len());
        for folder in &self.redirect_folders {
            let folder = normalize_redirect_folder(folder)?;
            for (index, existing) in normalized.iter().enumerate() {
                if redirect_paths_nested(&folder, existing) {
                    return Err(format!(
                        "Redirect folder {} duplicates or is nested with {}",
                        folder,
                        self.redirect_folders[index]
                    ));
                }
            }
            normalized.push(folder);
        }
        if self.pending_redirect_restore.len() > MAX_PENDING_REDIRECT_RESTORES {
            return Err(format!(
                "At most {MAX_PENDING_REDIRECT_RESTORES} pending folder restores are allowed"
            ));
        }
        let mut pending = Vec::with_capacity(self.pending_redirect_restore.len());
        for folder in &self.pending_redirect_restore {
            let folder = normalize_redirect_folder(folder)?;
            if pending.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&folder)) {
                return Err(format!("Duplicate pending folder restore: {folder}"));
            }
            pending.push(folder);
        }
        Ok(())
    }

    pub fn normalize(&mut self) {
        self.drive_letter = self.drive_letter.to_ascii_uppercase();
        self.temp_folder = self.temp_folder.trim().to_string();
        self.fallback_message = self.fallback_message.trim().to_string();
        self.redirect_folders = self
            .redirect_folders
            .iter()
            .map(|folder| normalize_redirect_folder(folder).unwrap_or_else(|_| folder.trim().to_string()))
            .collect();
        self.pending_redirect_restore = self.pending_redirect_restore.iter()
            .map(|folder| normalize_redirect_folder(folder).unwrap_or_else(|_| folder.trim().to_string()))
            .collect();
    }

    pub fn root(&self) -> String {
        format!("{}:\\", self.drive_letter)
    }

    pub fn temp_dir(&self) -> String {
        format!("{}{}", self.root(), self.temp_folder)
    }

    pub fn ready_file(&self) -> String {
        format!("{}.ramdisk-ready", self.root())
    }

    pub fn mount_point(&self) -> String {
        format!("{}:", self.drive_letter)
    }

    pub fn ram_bytes(&self) -> u64 {
        u64::from(self.ram_gib) * 1024 * 1024 * 1024
    }

    pub fn fallback_text(&self, base: &str) -> String {
        let extra = self.fallback_message.trim();
        if extra.is_empty() {
            base.to_string()
        } else {
            format!("{base}\n\n{extra}")
        }
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(format!("Cannot read {}: {error}", path.display())),
        };
        let config: Self = serde_json::from_str(&text)
            .map_err(|error| format!("Invalid config {}: {error}", path.display()))?;
        config
            .validate()
            .map_err(|error| format!("Invalid config {}: {error}", path.display()))?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Cannot create {}: {error}", parent.display()))?;
        }
        let mut json = serde_json::to_string_pretty(self)
            .map_err(|error| format!("Cannot serialize config: {error}"))?;
        json.push('\n');
        let temporary = PathBuf::from(format!("{}.tmp", path.display()));
        fs::write(&temporary, json)
            .map_err(|error| format!("Cannot write {}: {error}", temporary.display()))?;
        fs::rename(&temporary, path).map_err(|error| {
            let _ = fs::remove_file(&temporary);
            format!("Cannot replace {}: {error}", path.display())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_keep_previous_drive_folder_and_size() {
        let config = Config::default();
        assert_eq!(config.root(), "R:\\");
        assert_eq!(config.temp_dir(), r"R:\Temp");
        assert_eq!(config.ready_file(), r"R:\.ramdisk-ready");
        assert_eq!(config.mount_point(), "R:");
        assert_eq!(config.ram_bytes(), 8 * 1024 * 1024 * 1024);
        assert!(config.autostart);
    }

    #[test]
    fn derives_paths_from_settings() {
        let config = Config {
            drive_letter: 'Q',
            temp_folder: "Scratch".into(),
            ram_gib: 12,
            autostart: false,
            fallback_message: "Check IT.".into(),
            ..Config::default()
        };
        config.validate().unwrap();
        assert_eq!(config.temp_dir(), r"Q:\Scratch");
        assert_eq!(config.mount_point(), "Q:");
        assert_eq!(config.ram_bytes(), 12 * 1024 * 1024 * 1024);
        assert_eq!(config.fallback_text("Fallback"), "Fallback\n\nCheck IT.");
    }

    #[test]
    fn identifies_folder_only_settings_changes() {
        let old = Config {
            redirect_folders: vec![r"C:\Cache".into()],
            ..Config::default()
        };
        let next = Config {
            redirect_folders: vec![r"D:\Cache".into()],
            ..old.clone()
        };
        assert!(old.differs_only_in_redirect_folders(&next));
        assert!(old.same_except_redirect_folders(&next));
        assert!(!old.differs_only_in_redirect_folders(&old));

        let changed_mount = Config {
            ram_gib: old.ram_gib + 1,
            ..next.clone()
        };
        assert!(!old.same_except_redirect_folders(&changed_mount));
        assert!(!old.differs_only_in_redirect_folders(&changed_mount));
    }

    #[test]
    fn rejects_unsafe_settings() {
        let mut config = Config::default();
        for folder in [
            "", " ", "Temp ", "Temp.", ".", "..", "a/b", r"a\b", "a:b", "CON", "nul.txt", "x?",
        ] {
            config.temp_folder = folder.into();
            assert!(config.validate().is_err(), "folder {folder:?} accepted");
        }
        config.temp_folder = "Temp".into();
        config.drive_letter = 'r';
        assert!(config.validate().is_err());
        config.drive_letter = 'R';
        config.ram_gib = 0;
        assert!(config.validate().is_err());
        config.ram_gib = MAX_RAM_GIB + 1;
        assert!(config.validate().is_err());
        config.ram_gib = 8;
        config.fallback_message = "x".repeat(MAX_FALLBACK_MESSAGE + 1);
        assert!(config.validate().is_err());
        config.fallback_message = "bad\x07text".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn missing_optional_fields_fall_back_to_defaults() {
        let config: Config = serde_json::from_str(r#"{"ram_gib":4}"#).unwrap();
        assert_eq!(config.ram_gib, 4);
        assert_eq!(config.drive_letter, 'R');
        assert_eq!(config.temp_folder, "Temp");
        assert!(config.autostart);
    }

    #[test]
    fn pending_redirect_restores_roundtrip_and_reject_duplicates() {
        let dir = std::env::temp_dir().join(format!(
            "ramdisk-config-pending-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let mut config = Config::default();
        config.pending_redirect_restore = vec![r"C:\OldCache".into()];
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
        config.pending_redirect_restore.push(r"c:\oldcache\".into());
        assert!(config.validate().is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_default_and_saved_file_roundtrips() {
        let dir = std::env::temp_dir().join(format!("ramdisk-config-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("RAMDisk").join("config.json");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        let mut config = Config::default();
        config.drive_letter = 'S';
        config.autostart = false;
        config.fallback_message = "Line".into();
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
        fs::write(&path, "{broken").unwrap();
        assert!(Config::load(&path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_gui_input() {
        let mut config = Config {
            drive_letter: 'r',
            temp_folder: "  Temp  ".into(),
            fallback_message: "  hello  ".into(),
            ..Config::default()
        };
        config.normalize();
        assert_eq!(config.drive_letter, 'R');
        assert_eq!(config.temp_folder, "Temp");
        assert_eq!(config.fallback_message, "hello");
        config.validate().unwrap();
    }

    #[test]
    fn validates_and_normalizes_redirect_folders() {
        let mut config = Config::default();
        config.redirect_folders = vec![
            r"c:\users\me\AppData\Local\Google\Chrome\User Data\Default\Cache\ ".into(),
            r"D:/Work/cache/".into(),
        ];
        config.normalize();
        assert_eq!(config.redirect_folders[0], r"C:\users\me\AppData\Local\Google\Chrome\User Data\Default\Cache");
        assert_eq!(config.redirect_folders[1], r"D:\Work\cache");
        config.validate().unwrap();

        for bad in [
            "", "relative\\path", r"C:\", r"C:\foo\\bar", r"C:\foo\..\bar",
            r"C:\foo.", r"C:\CON", r"\\server\share\foo", r"C:\a?b", r"\\?\C:\foo",
        ] {
            let mut config = Config::default();
            config.redirect_folders = vec![bad.into()];
            assert!(config.validate().is_err(), "redirect {bad:?} accepted");
        }

        let mut duplicate = Config::default();
        duplicate.redirect_folders = vec![r"C:\Cache".into(), r"c:\cache\".into()];
        assert!(duplicate.validate().is_err());

        let mut nested = Config::default();
        nested.redirect_folders = vec![r"C:\Cache".into(), r"C:\Cache\Child".into()];
        assert!(nested.validate().is_err());

        let mut too_many = Config::default();
        too_many.redirect_folders = (0..=MAX_REDIRECT_FOLDERS)
            .map(|i| format!(r"C:\Cache{i}"))
            .collect();
        assert!(too_many.validate().is_err());
    }
}

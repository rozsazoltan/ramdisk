use ramdisk::config::Config;
use std::{
    ffi::{c_void, OsStr},
    fs,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr,
};

type Hkey = *mut c_void;
const HKEY_CURRENT_USER: Hkey = 0x80000001_u32 as i32 as isize as Hkey;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PATH_NOT_FOUND: i32 = 3;

pub const DISK_CACHE_SIZE_BYTES: u32 = 256 * 1024 * 1024;
pub const FIREFOX_ABOUT_CONFIG: [&str; 3] = [
    "browser.cache.disk.enable = false",
    "browser.cache.memory.enable = true",
    "browser.cache.memory.capacity = 262144",
];
pub const FIREFOX_TOR_NOTE: &str =
    "Tor Browser normally defaults to memory-only cache with browser.cache.memory.capacity = -1; verify the values in about:config.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChromiumBrowser {
    pub name: &'static str,
    pub policy_key: &'static str,
    pub folder: &'static str,
}

pub const CHROMIUM_BROWSERS: [ChromiumBrowser; 5] = [
    ChromiumBrowser {
        name: "Chrome",
        policy_key: r"Software\Policies\Google\Chrome",
        folder: "Chrome",
    },
    ChromiumBrowser {
        name: "Brave",
        policy_key: r"Software\Policies\BraveSoftware\Brave",
        folder: "Brave",
    },
    ChromiumBrowser {
        name: "Edge",
        policy_key: r"Software\Policies\Microsoft\Edge",
        folder: "Edge",
    },
    ChromiumBrowser {
        name: "Helium",
        policy_key: r"Software\Policies\Helium",
        folder: "Helium",
    },
    ChromiumBrowser {
        name: "Chromium",
        policy_key: r"Software\Policies\Chromium",
        folder: "Chromium",
    },
];

#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        key: Hkey,
        subkey: *const u16,
        reserved: u32,
        class: *mut u16,
        options: u32,
        access: u32,
        security: *mut c_void,
        result: *mut Hkey,
        disposition: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(
        key: Hkey,
        subkey: *const u16,
        options: u32,
        access: u32,
        result: *mut Hkey,
    ) -> i32;
    fn RegQueryValueExW(
        key: Hkey,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: Hkey,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegDeleteValueW(key: Hkey, name: *const u16) -> i32;
    fn RegCloseKey(key: Hkey) -> i32;
}

struct Key(Hkey);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

fn error_text(code: i32) -> String {
    std::io::Error::from_raw_os_error(code).to_string()
}

fn open_existing(subkey: &str, access: u32) -> Result<Option<Key>, String> {
    let subkey_wide = wide(subkey);
    let mut handle = ptr::null_mut();
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_wide.as_ptr(),
            0,
            access,
            &mut handle,
        )
    };
    match result {
        0 => Ok(Some(Key(handle))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        code => Err(format!(
            "Cannot open HKCU\\{subkey}: {}",
            error_text(code)
        )),
    }
}

fn create_key(subkey: &str) -> Result<Key, String> {
    let subkey_wide = wide(subkey);
    let mut handle = ptr::null_mut();
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_wide.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            ptr::null_mut(),
            &mut handle,
            ptr::null_mut(),
        )
    };
    if result != 0 {
        return Err(format!(
            "Cannot create HKCU\\{subkey}: {}",
            error_text(result)
        ));
    }
    Ok(Key(handle))
}

fn set_string(key: &Key, name: &str, value: &str) -> Result<(), String> {
    let name_wide = wide(name);
    let units: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let bytes = units.len() * std::mem::size_of::<u16>();
    let result = unsafe {
        RegSetValueExW(
            key.0,
            name_wide.as_ptr(),
            0,
            REG_SZ,
            units.as_ptr().cast(),
            bytes as u32,
        )
    };
    if result != 0 {
        return Err(format!("Cannot set {name}: {}", error_text(result)));
    }
    Ok(())
}

fn set_dword(key: &Key, name: &str, value: u32) -> Result<(), String> {
    let name_wide = wide(name);
    let bytes = value.to_le_bytes();
    let result = unsafe {
        RegSetValueExW(
            key.0,
            name_wide.as_ptr(),
            0,
            REG_DWORD,
            bytes.as_ptr(),
            4,
        )
    };
    if result != 0 {
        return Err(format!("Cannot set {name}: {}", error_text(result)));
    }
    Ok(())
}

fn query_string(key: &Key, name: &str) -> Result<Option<String>, String> {
    let name_wide = wide(name);
    let mut kind = 0u32;
    let mut len = 0u32;
    let result = unsafe {
        RegQueryValueExW(
            key.0,
            name_wide.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            ptr::null_mut(),
            &mut len,
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if result != 0 {
        return Err(format!("Cannot read {name}: {}", error_text(result)));
    }
    if kind != REG_SZ && kind != REG_EXPAND_SZ {
        return Err(format!("{name} is not a string registry value"));
    }
    if len == 0 {
        return Ok(Some(String::new()));
    }
    if len % 2 != 0 {
        return Err(format!("{name} has an invalid string length"));
    }
    let mut bytes = vec![0u8; len as usize];
    let result = unsafe {
        RegQueryValueExW(
            key.0,
            name_wide.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            bytes.as_mut_ptr(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(format!("Cannot read {name}: {}", error_text(result)));
    }
    let units: Vec<u16> = bytes[..len as usize]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16(&units)
        .map(Some)
        .map_err(|error| format!("{name} is not valid UTF-16: {error}"))
}

fn query_dword(key: &Key, name: &str) -> Result<Option<u32>, String> {
    let name_wide = wide(name);
    let mut kind = 0u32;
    let mut len = 4u32;
    let mut bytes = [0u8; 4];
    let result = unsafe {
        RegQueryValueExW(
            key.0,
            name_wide.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            bytes.as_mut_ptr(),
            &mut len,
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if result != 0 {
        return Err(format!("Cannot read {name}: {}", error_text(result)));
    }
    if kind != REG_DWORD || len != 4 {
        return Err(format!("{name} is not a DWORD registry value"));
    }
    Ok(Some(u32::from_le_bytes(bytes)))
}

pub fn cache_root(config: &Config) -> String {
    format!("{}Apps", config.root())
}

pub fn cache_dir(config: &Config, browser: &ChromiumBrowser) -> String {
    format!("{}\\{}\\Cache", cache_root(config), browser.folder)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserState {
    pub name: &'static str,
    pub policy_key: &'static str,
    pub expected_dir: String,
    pub disk_cache_dir: Option<String>,
    pub disk_cache_size: Option<u32>,
}

impl BrowserState {
    pub fn is_default(&self) -> bool {
        self.disk_cache_dir.is_none() && self.disk_cache_size.is_none()
    }

    pub fn is_configured(&self) -> bool {
        self.disk_cache_dir
            .as_deref()
            .is_some_and(|dir| dir.eq_ignore_ascii_case(&self.expected_dir))
            && self.disk_cache_size == Some(DISK_CACHE_SIZE_BYTES)
    }
}

pub fn states(config: &Config) -> Result<Vec<BrowserState>, String> {
    let mut result = Vec::with_capacity(CHROMIUM_BROWSERS.len());
    for browser in &CHROMIUM_BROWSERS {
        let expected_dir = cache_dir(config, browser);
        let (disk_cache_dir, disk_cache_size) =
            match open_existing(browser.policy_key, KEY_QUERY_VALUE)? {
                Some(key) => (
                    query_string(&key, "DiskCacheDir")?,
                    query_dword(&key, "DiskCacheSize")?,
                ),
                None => (None, None),
            };
        result.push(BrowserState {
            name: browser.name,
            policy_key: browser.policy_key,
            expected_dir,
            disk_cache_dir,
            disk_cache_size,
        });
    }
    Ok(result)
}

pub struct ApplyResult {
    pub browsers: usize,
    pub mounted: bool,
}

pub fn apply_chromium_policies(config: &Config) -> Result<ApplyResult, String> {
    let mounted = Path::new(&config.root()).try_exists().unwrap_or(false);
    if mounted {
        for browser in &CHROMIUM_BROWSERS {
            let dir = cache_dir(config, browser);
            fs::create_dir_all(&dir)
                .map_err(|error| format!("Cannot create cache folder {dir}: {error}"))?;
        }
    }
    for browser in &CHROMIUM_BROWSERS {
        let key = create_key(browser.policy_key)?;
        set_string(&key, "DiskCacheDir", &cache_dir(config, browser))?;
        set_dword(&key, "DiskCacheSize", DISK_CACHE_SIZE_BYTES)?;
    }
    Ok(ApplyResult {
        browsers: CHROMIUM_BROWSERS.len(),
        mounted,
    })
}

pub struct ResetResult {
    pub browsers: usize,
    pub values_removed: usize,
}

pub fn reset_chromium_policies() -> Result<ResetResult, String> {
    let mut browsers = 0usize;
    let mut values_removed = 0usize;
    for browser in &CHROMIUM_BROWSERS {
        let Some(key) = open_existing(browser.policy_key, KEY_QUERY_VALUE | KEY_SET_VALUE)?
        else {
            continue;
        };
        browsers += 1;
        for value in ["DiskCacheDir", "DiskCacheSize"] {
            let name = wide(value);
            let result = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
            match result {
                0 => values_removed += 1,
                ERROR_FILE_NOT_FOUND => {}
                code => {
                    return Err(format!(
                        "Cannot remove {value} from HKCU\\{}: {}",
                        browser.policy_key,
                        error_text(code)
                    ));
                }
            }
        }
    }
    Ok(ResetResult {
        browsers,
        values_removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_browsers_use_expected_policy_keys_and_cache_paths() {
        let config = Config {
            drive_letter: 'R',
            ..Config::default()
        };
        assert_eq!(cache_root(&config), r"R:\Apps");
        assert_eq!(CHROMIUM_BROWSERS.len(), 5);
        assert_eq!(
            cache_dir(&config, &CHROMIUM_BROWSERS[0]),
            r"R:\Apps\Chrome\Cache"
        );
        assert_eq!(
            cache_dir(&config, &CHROMIUM_BROWSERS[1]),
            r"R:\Apps\Brave\Cache"
        );
        assert_eq!(
            cache_dir(&config, &CHROMIUM_BROWSERS[2]),
            r"R:\Apps\Edge\Cache"
        );
        assert_eq!(
            cache_dir(&config, &CHROMIUM_BROWSERS[3]),
            r"R:\Apps\Helium\Cache"
        );
        assert_eq!(
            cache_dir(&config, &CHROMIUM_BROWSERS[4]),
            r"R:\Apps\Chromium\Cache"
        );
        assert_eq!(
            CHROMIUM_BROWSERS[0].policy_key,
            r"Software\Policies\Google\Chrome"
        );
        assert_eq!(
            CHROMIUM_BROWSERS[2].policy_key,
            r"Software\Policies\Microsoft\Edge"
        );
        assert_eq!(DISK_CACHE_SIZE_BYTES, 268_435_456);
    }

    #[test]
    fn firefox_guide_contains_required_about_config_values() {
        assert_eq!(
            FIREFOX_ABOUT_CONFIG,
            [
                "browser.cache.disk.enable = false",
                "browser.cache.memory.enable = true",
                "browser.cache.memory.capacity = 262144"
            ]
        );
        assert!(FIREFOX_TOR_NOTE.contains("-1"));
    }

    #[test]
    fn browser_state_recognizes_default_and_configured_values() {
        let expected = r"R:\Apps\Chrome\Cache".to_string();
        let mut state = BrowserState {
            name: "Chrome",
            policy_key: r"Software\Policies\Google\Chrome",
            expected_dir: expected.clone(),
            disk_cache_dir: None,
            disk_cache_size: None,
        };
        assert!(state.is_default());
        assert!(!state.is_configured());
        state.disk_cache_dir = Some(expected.to_lowercase());
        state.disk_cache_size = Some(DISK_CACHE_SIZE_BYTES);
        assert!(!state.is_default());
        assert!(state.is_configured());
        state.disk_cache_size = Some(1024);
        assert!(!state.is_configured());
    }
}

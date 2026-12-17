use crate::{
    dependencies, runtime, settings, tasks,
    windows::{self as win, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    env, fs,
    ffi::{c_void, OsStr},
    io::{self, Write},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const MAX_CHECK_ATTEMPTS: u8 = 3;
const ASSET_EXE: &str = "ramdisk-windows-x64.exe";
const ASSET_SHA256: &str = "ramdisk-windows-x64.exe.sha256";
const PENDING_EXE: &str = "ramdisk-pending.exe";
const PENDING_META: &str = "pending.json";
const STATE_FILE: &str = "update-state.json";
const PROGRESS_FILE: &str = "progress.json";
const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/rozsazoltan/ramdisk/releases?per_page=20";
const DOWNLOAD_HOST: &str = "github.com";
const MAX_API_BYTES: usize = 2 * 1024 * 1024;
const MAX_SHA_BYTES: usize = 4096;
const MAX_EXE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Preparing,
    Downloading,
    Verifying,
    Stopping,
    Restoring,
    BackingUp,
    Installing,
    Restarting,
    Complete,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub schema: u32,
    pub request_id: String,
    pub version: String,
    pub phase: UpdatePhase,
    pub percent: u8,
    pub message: String,
    pub error: Option<String>,
}

struct ProgressWriter {
    path: Option<PathBuf>,
    request_id: String,
    version: String,
}

impl ProgressWriter {
    fn new(request_id: Option<&str>, version: &str) -> Result<Self> {
        let Some(request_id) = request_id.filter(|id| !id.is_empty()) else {
            return Ok(Self {
                path: None,
                request_id: String::new(),
                version: version.to_string(),
            });
        };
        let dir = update_dir_write()?;
        Ok(Self {
            path: Some(dir.join(PROGRESS_FILE)),
            request_id: request_id.to_string(),
            version: version.to_string(),
        })
    }

    fn write(&mut self, phase: UpdatePhase, percent: u8, message: &str, error: Option<&str>) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let progress = UpdateProgress {
            schema: 1,
            request_id: self.request_id.clone(),
            version: self.version.clone(),
            phase,
            percent: percent.min(100),
            message: message.to_string(),
            error: error.map(str::to_string),
        };
        let json = serde_json::to_vec(&progress)
            .map_err(|error| format!("Serialize update progress: {error}"))?;
        let temporary = path.with_extension("json.tmp");
        if fs::write(&temporary, &json).is_ok() && fs::rename(&temporary, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&temporary);
        fs::write(path, json)
            .map_err(|error| format!("Write update progress: {error}").into())
    }

    fn set(&mut self, phase: UpdatePhase, percent: u8, message: &str) -> Result<()> {
        self.write(phase, percent, message, None)
    }

    fn fail(&mut self, error: &str) {
        let _ = self.write(UpdatePhase::Failed, 100, "Update failed.", Some(error));
    }
}

pub fn read_progress(request_id: &str) -> Option<UpdateProgress> {
    let text = fs::read_to_string(update_dir_read().ok()?.join(PROGRESS_FILE)).ok()?;
    let progress: UpdateProgress = serde_json::from_str(&text).ok()?;
    (progress.schema == 1 && progress.request_id == request_id).then_some(progress)
}

fn valid_request_id(request_id: &str) -> bool {
    !request_id.is_empty()
        && request_id.len() <= 128
        && request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

type Handle = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        attributes: *const c_void,
        initial_owner: i32,
        name: *const u16,
    ) -> Handle;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
}

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        bypass: *const u16,
        flags: u32,
    ) -> Handle;
    fn WinHttpConnect(session: Handle, host: *const u16, port: u16, reserved: u32) -> Handle;
    fn WinHttpOpenRequest(
        connect: Handle,
        verb: *const u16,
        object: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> Handle;
    fn WinHttpSetTimeouts(
        handle: Handle,
        resolve: i32,
        connect: i32,
        send: i32,
        receive: i32,
    ) -> i32;
    fn WinHttpSetOption(handle: Handle, option: u32, buffer: *const c_void, length: u32) -> i32;
    fn WinHttpSendRequest(
        request: Handle,
        headers: *const u16,
        headers_length: u32,
        optional: *const c_void,
        optional_length: u32,
        total_length: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: Handle, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        request: Handle,
        info_level: u32,
        name: *const u16,
        buffer: *mut c_void,
        length: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        request: Handle,
        buffer: *mut c_void,
        to_read: u32,
        read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(handle: Handle) -> i32;
}

struct HttpHandle(Handle);
impl Drop for HttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

fn http_get(host: &str, path: &str, headers: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, String> {
    http_get_with_progress(host, path, headers, max_bytes, |_, _| {})
}

fn http_get_with_progress<F: FnMut(u64, Option<u64>)>(
    host: &str,
    path: &str,
    headers: &str,
    max_bytes: usize,
    mut progress: F,
) -> std::result::Result<Vec<u8>, String> {
    let agent = wide("RAMDisk-Updater/1.0");
    let session = HttpHandle(unsafe {
        WinHttpOpen(agent.as_ptr(), 4, ptr::null(), ptr::null(), 0)
    });
    if session.0.is_null() {
        return Err(format!("WinHTTP session failed: {}", io::Error::last_os_error()));
    }
    unsafe {
        WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 20000);
    }
    let host_w = wide(host);
    let connect = HttpHandle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), 443, 0) });
    if connect.0.is_null() {
        return Err(format!("WinHTTP connection failed: {}", io::Error::last_os_error()));
    }
    let verb = wide("GET");
    let path_w = wide(path);
    let request = HttpHandle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            0x0080_0000, // WINHTTP_FLAG_SECURE
        )
    });
    if request.0.is_null() {
        return Err(format!("WinHTTP request failed: {}", io::Error::last_os_error()));
    }
    // Follow HTTPS redirects (GitHub release assets redirect to githubusercontent), never downgrade to HTTP.
    let policy: u32 = 1; // WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
    unsafe {
        WinHttpSetOption(
            request.0,
            88, // WINHTTP_OPTION_REDIRECT_POLICY
            (&policy as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
    let headers_w = wide(headers);
    if unsafe {
        WinHttpSendRequest(
            request.0,
            headers_w.as_ptr(),
            u32::MAX,
            ptr::null(),
            0,
            0,
            0,
        )
    } == 0
    {
        return Err(format!("GitHub request failed: {}", io::Error::last_os_error()));
    }
    if unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) } == 0 {
        return Err(format!("GitHub response failed: {}", io::Error::last_os_error()));
    }
    let mut status = 0u32;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    if unsafe {
        WinHttpQueryHeaders(
            request.0,
            19 | 0x2000_0000, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
            ptr::null(),
            (&mut status as *mut u32).cast(),
            &mut status_len,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(format!("Could not read GitHub status: {}", io::Error::last_os_error()));
    }
    if status != 200 {
        let hint = if status == 403 || status == 429 {
            " (GitHub API rate limit or access denial)"
        } else {
            ""
        };
        return Err(format!("GitHub returned HTTP {status}{hint}"));
    }
    let mut content_length = 0u64;
    let mut content_length_size = std::mem::size_of::<u64>() as u32;
    let total = if unsafe {
        WinHttpQueryHeaders(
            request.0,
            2 | 0x2000_0000, // WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER
            ptr::null(),
            (&mut content_length as *mut u64).cast(),
            &mut content_length_size,
            ptr::null_mut(),
        )
    } != 0
        && content_length > 0
    {
        Some(content_length)
    } else {
        None
    };
    let mut result = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let mut read = 0u32;
        if unsafe {
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
            )
        } == 0
        {
            return Err(format!("GitHub download failed: {}", io::Error::last_os_error()));
        }
        if read == 0 {
            break;
        }
        if result.len() + read as usize > max_bytes {
            return Err(format!("GitHub response exceeds {} MiB limit", max_bytes / (1024 * 1024)));
        }
        result.extend_from_slice(&buffer[..read as usize]);
        progress(result.len() as u64, total);
    }
    Ok(result)
}

fn download_url(version: &str, asset: &str) -> String {
    format!("/rozsazoltan/ramdisk/releases/download/v{version}/{asset}")
}

fn parse_sha256_file(text: &str, expected_name: &str) -> std::result::Result<String, String> {
    let mut parts = text.split_whitespace();
    let digest = parts.next().ok_or("SHA-256 file is empty")?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("SHA-256 file has an invalid digest".into());
    }
    if let Some(name) = parts.next() {
        if name.trim_start_matches('*') != expected_name {
            return Err(format!("SHA-256 file names {name}, expected {expected_name}"));
        }
    }
    if parts.next().is_some() {
        return Err("SHA-256 file has unexpected extra fields".into());
    }
    Ok(digest.to_ascii_lowercase())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseVersion {
    year: u32,
    month: u32,
    patch: u32,
    rc: Option<u32>,
}

fn parse_number(text: &str, allow_zero_leading: bool) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !allow_zero_leading && text.len() > 1 && text.starts_with('0') {
        return None;
    }
    text.parse().ok()
}

pub fn parse_version(text: &str) -> Option<ReleaseVersion> {
    let (core, rc) = match text.split_once("-rc.") {
        Some((core, rc)) => (core, Some(rc)),
        None => (text, None),
    };
    let mut core_parts = core.split('.');
    let year = core_parts.next()?;
    let month = core_parts.next()?;
    let patch = core_parts.next()?;
    if core_parts.next().is_some() || year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: u32 = year.parse().ok()?;
    let month: u32 = parse_number(month, false)?;
    let patch: u32 = parse_number(patch, false)?;
    if !(2000..=2099).contains(&year)
        || !(1..=12).contains(&month)
        || patch > 65535
    {
        return None;
    }
    let rc = match rc {
        Some(rc) => {
            let value: u32 = parse_number(rc, false)?;
            if value == 0 || value > 65535 {
                return None;
            }
            Some(value)
        }
        None => None,
    };
    Some(ReleaseVersion { year, month, patch, rc })
}

impl ReleaseVersion {
    fn order(&self, other: &Self) -> Ordering {
        (self.year, self.month, self.patch)
            .cmp(&(other.year, other.month, other.patch))
            .then_with(|| match (self.rc, other.rc) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            })
    }
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
}

fn select_update(
    releases: &[ApiRelease],
    current: &ReleaseVersion,
) -> std::result::Result<Option<String>, String> {
    let mut best: Option<(ReleaseVersion, String)> = None;
    for release in releases {
        if release.draft {
            continue;
        }
        let Some(tag) = release.tag_name.strip_prefix('v') else {
            continue;
        };
        let Some(version) = parse_version(tag) else {
            continue;
        };
        if version.order(current) != Ordering::Greater {
            continue;
        }
        let has_exe = release.assets.iter().any(|asset| asset.name == ASSET_EXE);
        let has_sha = release.assets.iter().any(|asset| asset.name == ASSET_SHA256);
        if !has_exe || !has_sha {
            continue;
        }
        let replace = best
            .as_ref()
            .map(|(existing, _)| version.order(existing) == Ordering::Greater)
            .unwrap_or(true);
        if replace {
            best = Some((version, tag.to_string()));
        }
    }
    Ok(best.map(|(_, version)| version))
}

pub fn check_latest(current: &str) -> std::result::Result<Option<String>, String> {
    let current = parse_version(current).ok_or_else(|| format!("Invalid current version: {current}"))?;
    let headers = "Accept: application/vnd.github+json\r\nUser-Agent: RAMDisk\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
    let body = http_get(API_HOST, API_PATH, headers, MAX_API_BYTES)?;
    let releases: Vec<ApiRelease> =
        serde_json::from_slice(&body).map_err(|error| format!("Invalid GitHub release response: {error}"))?;
    select_update(&releases, &current)
}

fn download_release_executable(
    version: &str,
    mut progress: Option<&mut ProgressWriter>,
) -> std::result::Result<(Vec<u8>, String), String> {
    let report = |progress: &mut Option<&mut ProgressWriter>, phase, percent, message| {
        if let Some(writer) = progress.as_deref_mut() {
            writer
                .set(phase, percent, message)
                .map_err(|error| error.to_string())
        } else {
            Ok(())
        }
    };
    parse_version(version).ok_or_else(|| format!("Invalid release version: {version}"))?;
    let headers = "Accept: */*\r\nUser-Agent: RAMDisk\r\n";
    report(&mut progress, UpdatePhase::Downloading, 4, "Fetching update checksum...")?;
    let sha_body = http_get(
        DOWNLOAD_HOST,
        &download_url(version, ASSET_SHA256),
        headers,
        MAX_SHA_BYTES,
    )?;
    let sha_text = String::from_utf8(sha_body).map_err(|_| "SHA-256 file is not UTF-8".to_string())?;
    let expected = parse_sha256_file(&sha_text, ASSET_EXE)?;
    report(&mut progress, UpdatePhase::Downloading, 6, "Downloading update...")?;
    let mut last_percent = 6u8;
    let bytes = {
        let bytes = http_get_with_progress(
            DOWNLOAD_HOST,
            &download_url(version, ASSET_EXE),
            headers,
            MAX_EXE_BYTES,
            |received, total| {
                if let Some(writer) = progress.as_deref_mut() {
                    let percent = total
                        .filter(|total| *total > 0)
                        .map(|total| {
                            (6 + (received as u128 * 40 / total as u128).min(40) as u8).min(46)
                        })
                        .unwrap_or(20);
                    if percent > last_percent {
                        last_percent = percent;
                        let _ = writer.set(UpdatePhase::Downloading, percent, "Downloading update...");
                    }
                }
            },
        )?;
        bytes
    };
    report(&mut progress, UpdatePhase::Verifying, 48, "Verifying update checksum...")?;
    let actual = dependencies::sha256(&bytes).map_err(|error| error.to_string())?;
    if actual != expected {
        return Err(format!("Downloaded update SHA-256 {actual} does not match {expected}"));
    }
    Ok((bytes, expected))
}

fn data_dir() -> Result<PathBuf> {
    Ok(runtime::program_data()?.join("RAMDisk"))
}

fn update_dir_read() -> Result<PathBuf> {
    Ok(data_dir()?.join("update"))
}

fn update_dir_write() -> Result<PathBuf> {
    let base = data_dir()?;
    runtime::ensure_protected_dir(&base)?;
    let dir = base.join("update");
    runtime::ensure_protected_dir(&dir)?;
    Ok(dir)
}

fn log(message: &str) {
    let _ = (|| -> Result<()> {
        let dir = update_dir_write()?;
        let file = dir.join("update.log");
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_secs())
            .unwrap_or_default();
        let mut handle = fs::OpenOptions::new().create(true).append(true).open(file)?;
        writeln!(handle, "{timestamp} {message}")?;
        Ok(())
    })();
}

fn utc_date_from_secs(seconds: u64) -> String {
    let days = (seconds / 86400) as i64;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}")
}

fn utc_today() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default();
    utc_date_from_secs(seconds)
}

#[derive(Serialize, Deserialize, Debug, Default, Clone)]
#[serde(default)]
struct UpdateState {
    schema: u32,
    last_auto_date: String,
    last_result: String,
}

fn read_state() -> std::result::Result<Option<UpdateState>, String> {
    let path = update_dir_read()
        .map_err(|error| error.to_string())?
        .join(STATE_FILE);
    if !path.try_exists().map_err(|error| error.to_string())? {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).map_err(|error| format!("Read update state: {error}"))?;
    let state: UpdateState =
        serde_json::from_str(&text).map_err(|error| format!("Invalid update state: {error}"))?;
    if state.schema != 1 {
        return Err(format!("Unsupported update state schema: {}", state.schema));
    }
    Ok(Some(state))
}

fn write_state(state: &UpdateState) -> std::result::Result<(), String> {
    let dir = update_dir_write().map_err(|error| error.to_string())?;
    let mut json = serde_json::to_string_pretty(state).map_err(|error| error.to_string())?;
    json.push('\n');
    runtime::write_protected_file(&dir.join(STATE_FILE), json.as_bytes())
        .map_err(|error| error.to_string())
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct PendingUpdate {
    schema: u32,
    version: String,
    from_version: String,
    sha256: String,
    app_dir: String,
}

fn normalize_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn read_pending() -> std::result::Result<Option<PendingUpdate>, String> {
    let dir = update_dir_read().map_err(|error| error.to_string())?;
    let meta = dir.join(PENDING_META);
    if !meta.try_exists().map_err(|error| error.to_string())? {
        return Ok(None);
    }
    runtime::verify_existing_file(&meta, true).map_err(|error| error.to_string())?;
    let text = fs::read_to_string(&meta).map_err(|error| format!("Read pending update: {error}"))?;
    let pending: PendingUpdate =
        serde_json::from_str(&text).map_err(|error| format!("Invalid pending update: {error}"))?;
    if pending.schema != 1 {
        return Err(format!("Unsupported pending update schema: {}", pending.schema));
    }
    let version = parse_version(&pending.version).ok_or("Pending update has an invalid version")?;
    let from = parse_version(&pending.from_version).ok_or("Pending update has an invalid source version")?;
    if version.order(&from) != Ordering::Greater {
        return Err("Pending update version is not newer than its source version".into());
    }
    if pending.sha256.len() != 64 || !pending.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Pending update has an invalid SHA-256".into());
    }
    let exe = dir.join(PENDING_EXE);
    runtime::verify_existing_file(&exe, true).map_err(|error| error.to_string())?;
    Ok(Some(pending))
}

fn stage_pending(
    version: &str,
    current: &str,
    app_dir: &Path,
    mut progress: Option<&mut ProgressWriter>,
) -> std::result::Result<PendingUpdate, String> {
    let candidate = parse_version(version).ok_or_else(|| format!("Invalid update version: {version}"))?;
    let current_version = parse_version(current).ok_or_else(|| format!("Invalid current version: {current}"))?;
    if candidate.order(&current_version) != Ordering::Greater {
        return Err(format!("Update version {version} is not newer than {current}"));
    }
    let (bytes, sha256) = download_release_executable(version, progress.as_deref_mut())?;
    if let Some(writer) = progress.as_deref_mut() {
        writer
            .set(UpdatePhase::Preparing, 50, "Saving update package...")
            .map_err(|error| error.to_string())?;
    }
    let dir = update_dir_write().map_err(|error| error.to_string())?;
    runtime::write_protected_file(&dir.join(PENDING_EXE), &bytes).map_err(|error| error.to_string())?;
    let pending = PendingUpdate {
        schema: 1,
        version: parse_version(version).map(|_| version.to_string()).unwrap(),
        from_version: current.to_string(),
        sha256,
        app_dir: app_dir.to_string_lossy().into_owned(),
    };
    let mut json = serde_json::to_string_pretty(&pending).map_err(|error| error.to_string())?;
    json.push('\n');
    runtime::write_protected_file(&dir.join(PENDING_META), json.as_bytes())
        .map_err(|error| error.to_string())?;
    Ok(pending)
}

fn pending_is_newer(pending: &PendingUpdate, current: &str) -> bool {
    match (parse_version(&pending.version), parse_version(current)) {
        (Some(version), Some(current)) => version.order(&current) == Ordering::Greater,
        _ => false,
    }
}

fn clear_pending() {
    if let Ok(dir) = update_dir_read() {
        let _ = fs::remove_file(dir.join(PENDING_META));
    }
}

struct UpdateLock(Handle);
impl UpdateLock {
    fn try_acquire() -> Option<Self> {
        let name = wide(r"Global\RAMDisk.Update");
        let handle = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        if unsafe { GetLastError() } == 183 {
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }
        Some(Self(handle))
    }
    fn acquire_timeout(timeout: Duration) -> Option<Self> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(lock) = Self::try_acquire() {
                return Some(lock);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}
impl Drop for UpdateLock {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn wait_for_pid(pid: u32, timeout: Duration) -> std::result::Result<(), String> {
    if pid == 0 {
        return Ok(());
    }
    let handle = unsafe { OpenProcess(0x0010_0000, 0, pid) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(87) {
            return Ok(());
        }
        return Err(format!("Could not wait for process {pid}: {error}"));
    }
    let wait = unsafe { WaitForSingleObject(handle, timeout.as_millis().min(u32::MAX as u128) as u32) };
    unsafe {
        CloseHandle(handle);
    }
    if wait == 0 || wait == 0x0000_0080 {
        Ok(())
    } else {
        Err(format!("Timed out waiting for process {pid}"))
    }
}

fn wait_for_replaceable(path: &Path, timeout: Duration) -> std::result::Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if !path.try_exists().map_err(|error| error.to_string())?
            || win::file_replaceable(path)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("File is still in use: {}", path.display()));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn stage_from_latest(current: &str, app_dir: &Path) -> std::result::Result<String, String> {
    if let Some(pending) = read_pending()? {
        if pending_is_newer(&pending, current) {
            return Ok(format!("pending {}", pending.version));
        }
        clear_pending();
    }
    match check_latest(current)? {
        Some(version) => {
            let pending = stage_pending(&version, current, app_dir, None)?;
            Ok(format!("staged {}", pending.version))
        }
        None => Ok("up to date".into()),
    }
}

pub fn auto_update_task() -> Result<()> {
    win::require_admin()?;
    let Some(_lock) = UpdateLock::try_acquire() else {
        log("Daily auto-update skipped: another update operation is running");
        return Ok(());
    };
    let today = utc_today();
    if read_state().ok().flatten().is_some_and(|state| state.last_auto_date == today) {
        return Ok(());
    }
    let current = env!("CARGO_PKG_VERSION");
    let result = runtime::app_dir()
        .map_err(|error| error.to_string())
        .and_then(|app_dir| stage_from_latest(current, &app_dir));
    let (last_result, level) = match &result {
        Ok(result) => (result.clone(), "info"),
        Err(error) => (error.clone(), "error"),
    };
    let _ = write_state(&UpdateState {
        schema: 1,
        last_auto_date: today,
        last_result: last_result.clone(),
    });
    log(&format!("Daily auto-update {level}: {last_result}"));
    Ok(())
}

fn spawn_install_worker(
    mode: &str,
    app_dir: &Path,
    sid: Option<&str>,
    relaunch_gui: bool,
    wait_pids: &[u32],
    swap_pid: Option<u32>,
    request_id: Option<&str>,
) -> std::result::Result<(), String> {
    let dir = update_dir_read().map_err(|error| error.to_string())?;
    let worker = dir.join(PENDING_EXE);
    if !worker.is_file() {
        return Err("Staged update executable is missing".into());
    }
    let mut command = Command::new(&worker);
    command.args(["update-install", "--mode", mode, "--app-dir", &app_dir.to_string_lossy()]);
    if let Some(sid) = sid {
        command.args(["--sid", sid]);
    }
    if relaunch_gui {
        command.arg("--relaunch-gui");
    }
    for pid in wait_pids {
        command.args(["--wait-pid", &pid.to_string()]);
    }
    if let Some(pid) = swap_pid {
        command.args(["--swap-pid", &pid.to_string()]);
    }
    if let Some(request_id) = request_id {
        command.args(["--request-id", request_id]);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir(app_dir)
        .creation_flags(win::CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| format!("Could not start update worker: {error}"))?;
    Ok(())
}

pub fn before_service_start() -> bool {
    let Ok(config) = settings::load() else {
        return false;
    };
    match Path::new(&config.root()).try_exists() {
        Ok(false) => {}
        _ => return false,
    }
    let Ok(app_dir) = runtime::app_dir() else {
        return false;
    };
    let root_exe = runtime::controller_exe_for(&app_dir);
    if root_exe.try_exists().unwrap_or(false) && !win::file_replaceable(&root_exe) {
        log("Before-service update deferred: controller executable is in use");
        return false;
    }
    let Some(_lock) = UpdateLock::try_acquire() else {
        return false;
    };
    let current = env!("CARGO_PKG_VERSION");
    let pending = match read_pending() {
        Ok(Some(pending)) if pending_is_newer(&pending, current) => Some(pending),
        Ok(_) => {
            clear_pending();
            let today = utc_today();
            let already_checked = read_state()
                .ok()
                .flatten()
                .is_some_and(|state| state.last_auto_date == today);
            if already_checked {
                None
            } else {
                let result = stage_from_latest(current, &app_dir);
                let last_result = match &result {
                    Ok(result) => result.clone(),
                    Err(error) => error.clone(),
                };
                let _ = write_state(&UpdateState {
                    schema: 1,
                    last_auto_date: today,
                    last_result: last_result.clone(),
                });
                log(&format!("Before-service auto-update: {last_result}"));
                match read_pending() {
                    Ok(Some(pending)) if pending_is_newer(&pending, current) => Some(pending),
                    _ => None,
                }
            }
        }
        Err(error) => {
            log(&format!("Before-service pending update ignored: {error}"));
            clear_pending();
            None
        }
    };
    let Some(pending) = pending else {
        return false;
    };
    if !runtime::runtime_dir_for(&app_dir).join("ramdisk.exe").try_exists().unwrap_or(false) {
        return false;
    }
    match spawn_install_worker(
        "before-service",
        &app_dir,
        None,
        false,
        &[std::process::id()],
        None,
        None,
    ) {
        Ok(()) => {
            log(&format!(
                "Before-service update worker launched for {}",
                pending.version
            ));
            true
        }
        Err(error) => {
            log(&format!("Before-service update worker failed to start: {error}"));
            false
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PrepareArgs {
    version: String,
    requester_pid: u32,
    request_id: Option<String>,
}

fn parse_prepare_args(args: &[String]) -> std::result::Result<PrepareArgs, String> {
    let mut version = None;
    let mut requester_pid = None;
    let mut request_id = None;
    let mut index = 0;
    while index < args.len() {
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("Missing value for {}", args[index]))?;
        match args[index].as_str() {
            "--version" => {
                if parse_version(value).is_none() {
                    return Err(format!("Invalid update version: {value}"));
                }
                version = Some(value.clone());
            }
            "--requester-pid" => {
                requester_pid = Some(value.parse::<u32>().map_err(|_| "Invalid requester PID".to_string())?);
            }
            "--request-id" => {
                if !valid_request_id(value) {
                    return Err("Invalid update request ID".into());
                }
                request_id = Some(value.clone());
            }
            other => return Err(format!("Unknown update-prepare option: {other}")),
        }
        index += 2;
    }
    Ok(PrepareArgs {
        version: version.ok_or("Missing --version")?,
        requester_pid: requester_pid.ok_or("Missing --requester-pid")?,
        request_id,
    })
}

pub fn prepare_gui_update(args: &[String]) -> Result<()> {
    win::require_admin()?;
    let parsed = parse_prepare_args(args).map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    let _controller = runtime::verify_controller_for_elevation()?;
    let app_dir = runtime::app_dir()?;
    win::require_user()?;
    let sid = win::user_sid()?;
    let current = env!("CARGO_PKG_VERSION");
    let _lock = UpdateLock::acquire_timeout(Duration::from_secs(15))
        .ok_or("Another RAMDisk update operation is still running")?;
    let mut progress = ProgressWriter::new(parsed.request_id.as_deref(), &parsed.version)?;
    progress.set(UpdatePhase::Preparing, 2, "Preparing update...")?;
    let pending = match stage_pending(&parsed.version, current, &app_dir, Some(&mut progress)) {
        Ok(pending) => pending,
        Err(error) => {
            progress.fail(&error);
            return Err(error.into());
        }
    };
    progress.set(UpdatePhase::Preparing, 54, "Launching update worker...")?;
    if let Err(error) = spawn_install_worker(
        "gui",
        &app_dir,
        Some(&sid),
        true,
        &[std::process::id()],
        Some(parsed.requester_pid),
        parsed.request_id.as_deref(),
    ) {
        progress.fail(&error);
        return Err(error.into());
    }
    log(&format!(
        "GUI update worker launched for {}",
        pending.version
    ));
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallMode {
    Gui,
    BeforeService,
}

#[derive(Debug, PartialEq, Eq)]
struct InstallArgs {
    mode: InstallMode,
    app_dir: PathBuf,
    sid: Option<String>,
    relaunch_gui: bool,
    wait_pids: Vec<u32>,
    swap_pid: Option<u32>,
    request_id: Option<String>,
}

fn parse_install_args(args: &[String]) -> std::result::Result<InstallArgs, String> {
    let mut mode = None;
    let mut app_dir = None;
    let mut sid = None;
    let mut relaunch_gui = false;
    let mut wait_pids = Vec::new();
    let mut swap_pid = None;
    let mut request_id = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--relaunch-gui" => {
                relaunch_gui = true;
                index += 1;
            }
            flag => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("Missing value for {flag}"))?;
                match flag {
                    "--mode" => {
                        mode = Some(match value.as_str() {
                            "gui" => InstallMode::Gui,
                            "before-service" => InstallMode::BeforeService,
                            other => return Err(format!("Invalid update mode: {other}")),
                        });
                    }
                    "--app-dir" => app_dir = Some(PathBuf::from(value)),
                    "--sid" => sid = Some(value.clone()),
                    "--wait-pid" => {
                        wait_pids.push(value.parse::<u32>().map_err(|_| "Invalid wait PID".to_string())?);
                    }
                    "--swap-pid" => {
                        let pid = value.parse::<u32>().map_err(|_| "Invalid swap PID".to_string())?;
                        if pid == 0 {
                            return Err("Invalid swap PID".into());
                        }
                        swap_pid = Some(pid);
                    }
                    "--request-id" => {
                        if !valid_request_id(value) {
                            return Err("Invalid update request ID".into());
                        }
                        request_id = Some(value.clone());
                    }
                    other => return Err(format!("Unknown update-install option: {other}")),
                }
                index += 2;
            }
        }
    }
    let result = InstallArgs {
        mode: mode.ok_or("Missing --mode")?,
        app_dir: app_dir.ok_or("Missing --app-dir")?,
        sid,
        relaunch_gui,
        wait_pids,
        swap_pid,
        request_id,
    };
    if result.mode == InstallMode::Gui {
        let sid = result.sid.as_deref().ok_or("Missing --sid for GUI update")?;
        if !win::valid_sid(sid) || sid == "S-1-5-18" || !result.relaunch_gui {
            return Err("Invalid GUI update identity or relaunch option".into());
        }
        if result.swap_pid.is_some() != result.request_id.is_some() {
            return Err("GUI update swap PID and request ID must be provided together".into());
        }
    } else if result.swap_pid.is_some() || result.request_id.is_some() {
        return Err("Before-service updates cannot swap a GUI process".into());
    }
    if !result.app_dir.is_absolute() {
        return Err("Update application directory must be absolute".into());
    }
    Ok(result)
}

fn restore_old_files(
    root_exe: &Path,
    runtime_dir: &Path,
    root_bytes: &[u8],
    runtime_bytes: Option<&[u8]>,
    manifest_bytes: Option<&[u8]>,
) -> std::result::Result<(), String> {
    runtime::write_protected_file(root_exe, root_bytes).map_err(|error| error.to_string())?;
    if let Some(bytes) = runtime_bytes {
        runtime::write_protected_file(&runtime_dir.join("ramdisk.exe"), bytes)
            .map_err(|error| error.to_string())?;
    }
    if let Some(bytes) = manifest_bytes {
        runtime::write_protected_file(&runtime_dir.join("manifest.json"), bytes)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn process_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(0x0010_0000, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let wait = unsafe { WaitForSingleObject(handle, 0) };
    unsafe {
        CloseHandle(handle);
    }
    wait == 0x0000_0102 // WAIT_TIMEOUT
}

fn run_install_worker(args: &InstallArgs) -> std::result::Result<(), String> {
    win::require_admin().map_err(|error| error.to_string())?;
    if args.mode == InstallMode::Gui {
        win::require_user().map_err(|error| error.to_string())?;
    }
    for pid in &args.wait_pids {
        wait_for_pid(*pid, Duration::from_secs(120))?;
    }
    let _lock = UpdateLock::acquire_timeout(Duration::from_secs(60))
        .ok_or("Another RAMDisk update operation is still running")?;
    let pending = read_pending()?.ok_or("No staged update metadata found")?;
    let current = env!("CARGO_PKG_VERSION");
    if pending.version != current {
        return Err(format!(
            "Staged update is {}, worker is {current}",
            pending.version
        ));
    }
    if normalize_path(&args.app_dir) != normalize_path(Path::new(&pending.app_dir)) {
        return Err("Staged update belongs to a different application folder".into());
    }
    let app_dir = args.app_dir.clone();
    let root_exe = runtime::controller_exe_for(&app_dir);
    let runtime_dir = runtime::runtime_dir_for(&app_dir);
    let runtime_exists = runtime_dir.try_exists().map_err(|error| error.to_string())?;
    let mut progress = ProgressWriter::new(args.request_id.as_deref(), &pending.version)
        .map_err(|error| error.to_string())?;
    progress
        .set(UpdatePhase::Verifying, 56, "Validating update package...")
        .map_err(|error| error.to_string())?;
    runtime::prepare_app_dir(&app_dir, &root_exe).map_err(|error| error.to_string())?;
    if runtime_exists {
        runtime::validate_runtime_dir(&app_dir).map_err(|error| error.to_string())?;
        let backend = runtime_dir.join("memefs-x64.exe");
        let winfsp = runtime_dir.join("winfsp-x64.dll");
        if !backend.is_file() || !winfsp.is_file() {
            return Err("Protected runtime backend files are missing".into());
        }
        dependencies::memfs_status(&backend).map_err(|error| error.to_string())?;
        dependencies::winfsp_dll_status(&winfsp).map_err(|error| error.to_string())?;
    }
    let worker_path = env::current_exe().map_err(|error| error.to_string())?;
    let new_bytes = fs::read(&worker_path).map_err(|error| error.to_string())?;
    if new_bytes.len() > MAX_EXE_BYTES {
        return Err("Update executable is too large".into());
    }
    let actual_sha = dependencies::sha256(&new_bytes).map_err(|error| error.to_string())?;
    if actual_sha != pending.sha256 {
        return Err("Staged update executable checksum mismatch".into());
    }
    if parse_version(&pending.version)
        .zip(parse_version(&pending.from_version))
        .map(|(version, from)| version.order(&from) != Ordering::Greater)
        .unwrap_or(true)
    {
        return Err("Staged update version is not newer".into());
    }
    let dir = update_dir_write().map_err(|error| error.to_string())?;
    progress
        .set(UpdatePhase::BackingUp, 64, "Backing up current version...")
        .map_err(|error| error.to_string())?;
    let old_root = fs::read(&root_exe).map_err(|error| error.to_string())?;
    let old_runtime = if runtime_exists {
        Some(fs::read(runtime_dir.join("ramdisk.exe")).map_err(|error| error.to_string())?)
    } else {
        None
    };
    let old_manifest = if runtime_exists {
        Some(fs::read(runtime_dir.join("manifest.json")).map_err(|error| error.to_string())?)
    } else {
        None
    };
    runtime::write_protected_file(&dir.join("backup-root.exe"), &old_root)
        .map_err(|error| error.to_string())?;
    if let Some(bytes) = &old_runtime {
        runtime::write_protected_file(&dir.join("backup-runtime.exe"), bytes)
            .map_err(|error| error.to_string())?;
    }
    if let Some(bytes) = &old_manifest {
        runtime::write_protected_file(&dir.join("backup-manifest.json"), bytes)
            .map_err(|error| error.to_string())?;
    }
    let config = settings::load().map_err(|error| error.to_string())?;
    let had_install_tasks = tasks::install_tasks_exist().map_err(|error| error.to_string())?;
    let was_mounted = Path::new(&config.root()).try_exists().unwrap_or(false);
    let preserve_tasks = args.mode == InstallMode::Gui && had_install_tasks;
    let mut removed_tasks = false;
    match args.mode {
        InstallMode::Gui => {
            if had_install_tasks || was_mounted {
                progress
                    .set(UpdatePhase::Stopping, 74, "Stopping RAM disk tasks...")
                    .map_err(|error| error.to_string())?;
                if preserve_tasks {
                    if let Err(error) = tasks::stop_for_update(&config) {
                        let _ = tasks::resume_tasks_after_update(was_mounted);
                        return Err(error.to_string());
                    }
                } else {
                    tasks::stop_and_remove_restoring(&config).map_err(|error| error.to_string())?;
                    removed_tasks = true;
                }
            }
        }
        InstallMode::BeforeService => {
            tasks::end_watchdog_for_update();
        }
    }
    if let Some(pid) = args.swap_pid {
        progress
            .set(
                UpdatePhase::Restarting,
                86,
                "Installing update and restarting RAMDisk...",
            )
            .map_err(|error| error.to_string())?;
        wait_for_pid(pid, Duration::from_secs(120))?;
    }
    let _ = progress.set(UpdatePhase::Installing, 92, "Installing update...");
    let applied = (|| -> std::result::Result<(), String> {
        wait_for_replaceable(&root_exe, Duration::from_secs(15))?;
        if runtime_exists {
            wait_for_replaceable(&runtime_dir.join("ramdisk.exe"), Duration::from_secs(15))?;
        }
        runtime::write_protected_file(&root_exe, &new_bytes).map_err(|error| error.to_string())?;
        if runtime_exists {
            runtime::write_runtime_exe(&app_dir, &new_bytes).map_err(|error| error.to_string())?;
            runtime::write_runtime_manifest(&app_dir).map_err(|error| error.to_string())?;
        }
        Ok(())
    })();
    if let Err(error) = applied {
        let rollback = restore_old_files(
            &root_exe,
            &runtime_dir,
            &old_root,
            old_runtime.as_deref(),
            old_manifest.as_deref(),
        );
        if preserve_tasks {
            let _ = tasks::resume_tasks_after_update(was_mounted);
        } else if removed_tasks {
            let _ = tasks::register_tasks(&config);
            if was_mounted {
                let _ = tasks::start();
            }
        }
        return Err(match rollback {
            Ok(()) => format!("Update failed and previous files were restored: {error}"),
            Err(rollback_error) => format!(
                "Update failed: {error}; restoring the previous version also failed: {rollback_error}"
            ),
        });
    }
    clear_pending();
    match args.mode {
        InstallMode::Gui => {
            if preserve_tasks {
                if let Err(error) = tasks::resume_tasks_after_update(was_mounted) {
                    let rollback = restore_old_files(
                        &root_exe,
                        &runtime_dir,
                        &old_root,
                        old_runtime.as_deref(),
                        old_manifest.as_deref(),
                    );
                    let old_tasks = tasks::resume_tasks_after_update(was_mounted);
                    return Err(format!(
                        "Could not restore updated tasks: {error}; rollback: {rollback:?}; old tasks: {old_tasks:?}"
                    ));
                }
                if let Err(error) = tasks::ensure_update_task_for(&app_dir) {
                    log(&format!("Could not ensure the daily update task: {error}"));
                }
            } else {
                if had_install_tasks {
                    if let Err(error) = tasks::register_tasks(&config) {
                        let rollback = restore_old_files(
                            &root_exe,
                            &runtime_dir,
                            &old_root,
                            old_runtime.as_deref(),
                            old_manifest.as_deref(),
                        );
                        let old_tasks = tasks::register_tasks(&config);
                        if was_mounted && old_tasks.is_ok() {
                            let _ = tasks::start();
                        }
                        return Err(format!(
                            "Could not register updated tasks: {error}; rollback: {rollback:?}; old tasks: {old_tasks:?}"
                        ));
                    }
                }
                if was_mounted {
                    if let Err(error) = tasks::start() {
                        log(&format!("Updated tasks did not start automatically: {error}"));
                    }
                }
            }
            if let Some(sid) = args.sid.as_deref() {
                if let Err(error) = tasks::launch_gui_as_user(&app_dir, sid) {
                    log(&format!("Could not reopen RAMDisk automatically: {error}"));
                    win::message_box(
                        "RAMDisk update installed",
                        &format!("RAMDisk was updated, but the window could not reopen automatically: {error}"),
                    );
                }
            }
            let _ = progress.set(UpdatePhase::Complete, 100, "Update installed.");
        }
        InstallMode::BeforeService => {
            let _ = write_state(&UpdateState {
                schema: 1,
                last_auto_date: utc_today(),
                last_result: format!("installed {}", pending.version),
            });
            if let Err(error) = tasks::ensure_update_task_for(&app_dir) {
                log(&format!("Could not ensure the daily update task: {error}"));
            }
            if let Err(error) = tasks::restart_tasks_after_update(true) {
                log(&format!("Could not restart RAMDisk tasks after update: {error}"));
            }
        }
    }
    log(&format!("Update installed: {}", pending.version));
    Ok(())
}

pub fn install_update_worker(args: &[String]) -> Result<()> {
    let parsed = parse_install_args(args).map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    let fallback_dir = parsed.app_dir.clone();
    let fallback_sid = parsed.sid.clone();
    let fallback_mode = parsed.mode;
    let fallback_swap_pid = parsed.swap_pid;
    let fallback_request_id = parsed.request_id.clone();
    match run_install_worker(&parsed) {
        Ok(()) => Ok(()),
        Err(error) => {
            log(&format!("Update worker failed: {error}"));
            clear_pending();
            if let Some(request_id) = fallback_request_id.as_deref() {
                if let Ok(mut progress) =
                    ProgressWriter::new(Some(request_id), env!("CARGO_PKG_VERSION"))
                {
                    progress.fail(&error);
                }
            }
            if fallback_mode == InstallMode::Gui {
                if let Some(sid) = fallback_sid.as_deref() {
                    if fallback_swap_pid.is_some_and(process_running) {
                        // The still-open GUI reads the failed progress and unlocks itself.
                    } else {
                        win::message_box(
                            "RAMDisk update failed",
                            &format!("RAMDisk could not update: {error}\n\nStarting the previous version."),
                        );
                        if let Err(launch_error) = tasks::launch_gui_as_user(&fallback_dir, sid) {
                            log(&format!("Could not reopen RAMDisk after failure: {launch_error}"));
                        }
                    }
                }
            } else {
                let _ = write_state(&UpdateState {
                    schema: 1,
                    last_auto_date: utc_today(),
                    last_result: format!("update failed: {error}"),
                });
                let _ = tasks::restart_tasks_after_update(false);
            }
            Err(error.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> ReleaseVersion {
        parse_version(text).unwrap()
    }

    #[test]
    fn parses_and_orders_stable_and_rc_versions() {
        assert!(parse_version("2026.12.12").is_some());
        assert!(parse_version("2026.12.12-rc.1").is_some());
        for invalid in [
            "2026.012.1",
            "2026.12.01",
            "2026.12.1-rc.0",
            "2026.12.1-rc.01",
            "2026.12.1-beta.1",
            "2026.12.65536",
            "2026.12.1-rc.65536",
            "v2026.12.1",
        ] {
            assert!(parse_version(invalid).is_none(), "{invalid}");
        }
        assert_eq!(version("2026.12.13-rc.1").order(&version("2026.12.12")), Ordering::Greater);
        assert_eq!(version("2026.12.13").order(&version("2026.12.13-rc.2")), Ordering::Greater);
        assert_eq!(version("2026.12.13-rc.2").order(&version("2026.12.13-rc.1")), Ordering::Greater);
        assert_eq!(version("2026.12.13-rc.1").order(&version("2026.12.13-rc.1")), Ordering::Equal);
    }

    #[test]
    fn selects_newest_published_release_with_update_assets() {
        let releases: Vec<ApiRelease> = serde_json::from_str(
            r#"[
                {"tag_name":"v2026.12.15-rc.2","draft":true,"assets":[{"name":"ramdisk-windows-x64.exe"},{"name":"ramdisk-windows-x64.exe.sha256"}]},
                {"tag_name":"v2026.12.14","assets":[{"name":"ramdisk-windows-x64-setup.exe"}]},
                {"tag_name":"v2026.12.13-rc.2","assets":[{"name":"ramdisk-windows-x64.exe"},{"name":"ramdisk-windows-x64.exe.sha256"}]},
                {"tag_name":"v2026.12.13-rc.1","assets":[{"name":"ramdisk-windows-x64.exe.sha256"},{"name":"ramdisk-windows-x64.exe"}]},
                {"tag_name":"v2026.12.12","assets":[{"name":"ramdisk-windows-x64.exe"},{"name":"ramdisk-windows-x64.exe.sha256"}]}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            select_update(&releases, &version("2026.12.12")).unwrap().as_deref(),
            Some("2026.12.13-rc.2")
        );
        assert_eq!(
            select_update(&releases, &version("2026.12.13-rc.2")).unwrap(),
            None
        );
    }

    #[test]
    fn validates_checksum_file_format() {
        let digest = "a".repeat(64);
        assert_eq!(
            parse_sha256_file(&format!("{digest}  ramdisk-windows-x64.exe\n"), "ramdisk-windows-x64.exe").unwrap(),
            digest
        );
        assert_eq!(
            parse_sha256_file(&format!("{} *ramdisk-windows-x64.exe", digest.to_uppercase()), "ramdisk-windows-x64.exe").unwrap(),
            digest
        );
        assert!(parse_sha256_file("abc  ramdisk-windows-x64.exe", "ramdisk-windows-x64.exe").is_err());
        assert!(parse_sha256_file(&format!("{digest}  other.exe"), "ramdisk-windows-x64.exe").is_err());
    }

    #[test]
    fn formats_utc_dates_for_rate_limit_guard() {
        assert_eq!(utc_date_from_secs(0), "1970-01-01");
        assert_eq!(utc_date_from_secs(1_798_761_600), "2027-01-01");
        assert_eq!(utc_date_from_secs(1_797_292_800), "2026-12-15");
    }

    #[test]
    #[ignore = "requires GitHub network access"]
    fn live_github_release_metadata_is_reachable() {
        assert!(check_latest("2026.12.12").is_ok());
        let headers = "Accept: */*\r\nUser-Agent: RAMDisk\r\n";
        let sha = http_get(
            DOWNLOAD_HOST,
            &download_url("2026.12.12", "ramdisk-windows-x64-setup.exe.sha256"),
            headers,
            MAX_SHA_BYTES,
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&sha).contains("ramdisk-windows-x64-setup.exe"));
    }

    #[test]
    fn parses_update_helper_and_worker_arguments() {
        assert_eq!(
            parse_prepare_args(&["--version".into(), "2026.12.13".into(), "--requester-pid".into(), "42".into()]).unwrap(),
            PrepareArgs { version: "2026.12.13".into(), requester_pid: 42, request_id: None }
        );
        assert_eq!(
            parse_prepare_args(&[
                "--version".into(),
                "2026.12.13".into(),
                "--requester-pid".into(),
                "42".into(),
                "--request-id".into(),
                "123-456".into(),
            ])
            .unwrap(),
            PrepareArgs {
                version: "2026.12.13".into(),
                requester_pid: 42,
                request_id: Some("123-456".into()),
            }
        );
        assert!(parse_prepare_args(&[
            "--version".into(),
            "2026.12.13".into(),
            "--requester-pid".into(),
            "42".into(),
            "--request-id".into(),
            "bad id".into(),
        ])
        .is_err());
        assert!(parse_prepare_args(&["--version".into(), "bad".into(), "--requester-pid".into(), "42".into()]).is_err());
        let args = parse_install_args(&[
            "--mode".into(),
            "gui".into(),
            "--app-dir".into(),
            r"C:\Program Files\RAMDisk".into(),
            "--sid".into(),
            "S-1-5-21-1".into(),
            "--relaunch-gui".into(),
            "--wait-pid".into(),
            "10".into(),
            "--wait-pid".into(),
            "11".into(),
        ])
        .unwrap();
        assert_eq!(args.mode, InstallMode::Gui);
        assert!(args.relaunch_gui);
        assert_eq!(args.wait_pids, vec![10, 11]);
        assert_eq!(args.swap_pid, None);
        assert_eq!(args.request_id, None);
        let progress_args = parse_install_args(&[
            "--mode".into(),
            "gui".into(),
            "--app-dir".into(),
            r"C:\Program Files\RAMDisk".into(),
            "--sid".into(),
            "S-1-5-21-1".into(),
            "--relaunch-gui".into(),
            "--wait-pid".into(),
            "10".into(),
            "--swap-pid".into(),
            "11".into(),
            "--request-id".into(),
            "123-456".into(),
        ])
        .unwrap();
        assert_eq!(progress_args.swap_pid, Some(11));
        assert_eq!(progress_args.request_id.as_deref(), Some("123-456"));
        assert!(parse_install_args(&[
            "--mode".into(),
            "gui".into(),
            "--app-dir".into(),
            r"C:\Program Files\RAMDisk".into(),
            "--sid".into(),
            "S-1-5-21-1".into(),
            "--relaunch-gui".into(),
            "--swap-pid".into(),
            "11".into(),
        ])
        .is_err());
        assert!(parse_install_args(&[
            "--mode".into(),
            "gui".into(),
            "--app-dir".into(),
            r"C:\Program Files\RAMDisk".into(),
            "--sid".into(),
            "S-1-5-18".into(),
            "--relaunch-gui".into(),
        ])
        .is_err());
    }
}

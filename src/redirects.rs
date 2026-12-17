use crate::{runtime, windows as win};
use ramdisk::config::{normalize_redirect_folder, same_redirect_folder, Config};
use std::{
    collections::{HashSet, VecDeque},
    ffi::{c_void, OsStr, OsString},
    fs, io,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    ptr,
};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const SHARE_ALL: u32 = 0x7;
const MAX_REPARSE_BUFFER: usize = 16 * 1024;

type Handle = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn CreateDirectoryW(name: *const u16, attributes: *const c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        attributes: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn DeviceIoControl(
        handle: Handle,
        code: u32,
        input: *const c_void,
        input_size: u32,
        output: *mut c_void,
        output_size: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
}

#[derive(Default)]
pub struct Outcome {
    pub changed: usize,
    pub active: usize,
    pub errors: Vec<String>,
    pub failed_folders: Vec<String>,
    pub events: Vec<String>,
}

impl Outcome {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
    fn describe(label: &str, outcome: &Outcome) -> String {
        if outcome.errors.is_empty() {
            format!(
                "{label}: {} active, {} changed",
                outcome.active, outcome.changed
            )
        } else {
            format!("{label}: {}", outcome.errors.join("; "))
        }
    }
    pub fn describe_restore(&self) -> String {
        Self::describe("Folder restore", self)
    }
}

fn wide_path(path: &str) -> Vec<u16> {
    let path = path.trim_end_matches('\\');
    let converted = if path.starts_with(r"\\") {
        format!(r"\\?\UNC\{}", &path[2..])
    } else {
        format!(r"\\?\{}", path)
    };
    OsStr::new(&converted)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

fn is_reparse(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn redirect_hash(source: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for unit in source.to_lowercase().encode_utf16() {
        hash ^= u64::from(unit);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub fn folders_root(config: &Config) -> String {
    format!("{}Folders", config.root())
}

pub fn target_path(config: &Config, source: &str) -> Result<String, String> {
    let source = normalize_redirect_folder(source)?;
    Ok(format!(
        "{}\\{}",
        folders_root(config),
        redirect_hash(&source)
    ))
}

pub fn backup_path(source: &str) -> Result<String, String> {
    let source = normalize_redirect_folder(source)?;
    let path = Path::new(&source);
    let parent = path.parent().ok_or("Redirect folder has no parent")?;
    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid redirect folder name")?;
    let name = format!("{leaf}.ramdisk-backup-{}", redirect_hash(&source));
    Ok(parent.join(name).to_string_lossy().into_owned())
}

fn lower_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches('\\')
        .replace('/', "\\")
        .to_lowercase()
}

fn valid_folder_string(path: &str) -> Result<String, String> {
    normalize_redirect_folder(path)
}

fn overlaps(path: &str, protected: &str) -> bool {
    let p = path.trim_end_matches('\\').to_lowercase();
    let q = protected.trim_end_matches('\\').to_lowercase();
    p == q || p.starts_with(&format!("{q}\\")) || q.starts_with(&format!("{p}\\"))
}

fn equal_or_ancestor(path: &str, protected: &str) -> bool {
    let p = path.trim_end_matches('\\').to_lowercase();
    let q = protected.trim_end_matches('\\').to_lowercase();
    p == q || q.starts_with(&format!("{p}\\"))
}

pub fn validate_source(source: &str, config: &Config) -> Result<String, String> {
    let source = valid_folder_string(source)?;
    let drive = source.as_bytes()[0].to_ascii_uppercase() as char;
    if drive == config.drive_letter.to_ascii_uppercase() {
        return Err(format!(
            "Cannot redirect a folder on the RAM disk drive: {source}"
        ));
    }
    let lower = source.to_lowercase();
    let leaf = Path::new(&source)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid redirect folder name")?
        .to_lowercase();
    if lower.as_bytes().get(2) == Some(&b'\\')
        && !lower[3..].contains('\\')
        && matches!(
            leaf.as_str(),
            "$recycle.bin"
                | "system volume information"
                | "recovery"
                | "boot"
                | "config.msi"
                | "documents and settings"
                | "perflogs"
        )
    {
        return Err(format!(
            "This Windows system folder cannot be redirected: {source}"
        ));
    }
    let windows = win::windows_directory().map_err(|error| error.to_string())?;
    let profile = runtime::profile_dir().map_err(|error| error.to_string())?;
    let protected = [
        windows,
        runtime::program_files().map_err(|e| e.to_string())?,
        runtime::program_files_x86().map_err(|e| e.to_string())?,
        runtime::program_data().map_err(|e| e.to_string())?,
    ];
    for path in &protected {
        if overlaps(&source, &lower_path(path)) {
            return Err(format!("System folder cannot be redirected: {source}"));
        }
    }
    if equal_or_ancestor(&source, &lower_path(&profile))
        || equal_or_ancestor(&source, &lower_path(&profile.join("AppData")))
        || equal_or_ancestor(&source, &lower_path(&profile.join("Desktop")))
        || equal_or_ancestor(&source, &lower_path(&profile.join("Documents")))
        || equal_or_ancestor(&source, &lower_path(&profile.join("Downloads")))
        || equal_or_ancestor(&source, &lower_path(&profile.join("Pictures")))
        || equal_or_ancestor(&source, &lower_path(&profile.join("Music")))
        || equal_or_ancestor(&source, &lower_path(&profile.join("Videos")))
    {
        return Err(format!(
            "User profile or shell folder cannot be redirected: {source}"
        ));
    }
    if let Ok(local) = runtime::local_app_data() {
        if equal_or_ancestor(&source, &lower_path(&local)) {
            return Err(format!(
                "AppData folder cannot be redirected as a whole: {source}"
            ));
        }
    }
    if let Ok(roaming) = runtime::roaming_app_data() {
        if equal_or_ancestor(&source, &lower_path(&roaming)) {
            return Err(format!(
                "AppData folder cannot be redirected as a whole: {source}"
            ));
        }
    }
    if let Ok(app) = runtime::app_dir() {
        if overlaps(&source, &lower_path(&app)) {
            return Err(format!(
                "The RAMDisk application folder cannot be redirected: {source}"
            ));
        }
    }
    Ok(source)
}

pub fn validate_pick(path: &str, config: &Config) -> Result<String, String> {
    let source = validate_source(path, config)?;
    let meta = fs::symlink_metadata(&source)
        .map_err(|error| format!("Cannot inspect {source}: {error}"))?;
    if is_reparse(&meta) || !meta.is_dir() {
        return Err(format!(
            "{source} must be a regular folder, not a shortcut or reparse point"
        ));
    }
    let parent = Path::new(&source)
        .parent()
        .ok_or("Redirect folder has no parent")?;
    runtime::ensure_local_ntfs(parent).map_err(|e| e.to_string())?;
    runtime::reject_reparse_components(parent).map_err(|e| e.to_string())?;
    Ok(source)
}

pub fn validate_config(config: &Config) -> Result<(), String> {
    config.validate()?;
    for folder in config
        .redirect_folders
        .iter()
        .chain(&config.pending_redirect_restore)
    {
        validate_source(folder, config)?;
    }
    Ok(())
}

fn read_junction_target(path: &str) -> Result<Option<String>, String> {
    let name = wide_path(path);
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            0,
            SHARE_ALL,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        )
    };
    if handle as isize == -1 {
        return Err(format!(
            "Could not open reparse point {}: {}",
            path,
            io::Error::last_os_error()
        ));
    }
    let mut buffer = vec![0u16; MAX_REPARSE_BUFFER / 2];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 2) as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    let error = io::Error::last_os_error();
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        return Err(format!("Could not read reparse point {}: {error}", path));
    }
    if returned < 16 {
        return Err("Invalid reparse point data".into());
    }
    let tag = u32::from_u16_pair(buffer[0], buffer[1]);
    if tag != IO_REPARSE_TAG_MOUNT_POINT {
        return Ok(None);
    }
    let substitute_offset = buffer[4] as usize;
    let substitute_length = buffer[5] as usize;
    if substitute_offset % 2 != 0 || substitute_length % 2 != 0 || substitute_length == 0 {
        return Err("Invalid junction name data".into());
    }
    let start = 8 + substitute_offset / 2;
    let end = start + substitute_length / 2;
    if end > buffer.len() || end * 2 > returned as usize {
        return Err("Truncated junction name data".into());
    }
    let value = String::from_utf16(&buffer[start..end]).map_err(|e| e.to_string())?;
    let value = normalize_reparse_text(&value);
    let value = if value.len() > 3 {
        value.trim_end_matches('\\').to_string()
    } else {
        value
    };
    Ok(Some(value))
}

trait U16Pair {
    fn from_u16_pair(low: u16, high: u16) -> u32;
}
impl U16Pair for u32 {
    fn from_u16_pair(low: u16, high: u16) -> u32 {
        u32::from(low) | (u32::from(high) << 16)
    }
}

fn same_target(actual: &str, expected: &str) -> bool {
    actual
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(expected.trim_end_matches('\\'))
}

enum SourceState {
    Missing,
    NormalDir,
    Junction(String),
    OtherReparse,
}

// Only expose a junction whose target is the exact RAMDisk target for this source.
pub fn active_target(config: &Config, source: &str) -> Result<Option<String>, String> {
    let source = normalize_redirect_folder(source)?;
    match inspect_source(&source)? {
        SourceState::Junction(actual) => {
            let expected = target_path(config, &source)?;
            Ok(if same_target(&actual, &expected) {
                Some(actual)
            } else {
                None
            })
        }
        _ => Ok(None),
    }
}

fn inspect_source(source: &str) -> Result<SourceState, String> {
    match fs::symlink_metadata(source) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SourceState::Missing),
        Err(error) => return Err(format!("Cannot inspect {source}: {error}")),
        Ok(meta) => {
            if is_reparse(&meta) {
                return match read_junction_target(source)? {
                    Some(target) => Ok(SourceState::Junction(target)),
                    None => Ok(SourceState::OtherReparse),
                };
            }
            if !meta.is_dir() {
                return Err(format!("Not a folder: {source}"));
            }
            Ok(SourceState::NormalDir)
        }
    }
}

fn create_junction(source: &str, target: &str) -> Result<(), String> {
    let name = wide_path(source);
    if unsafe { CreateDirectoryW(name.as_ptr(), ptr::null()) } == 0 {
        return Err(format!(
            "Cannot create folder {}: {}",
            source,
            io::Error::last_os_error()
        ));
    }
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            SHARE_ALL,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        )
    };
    if handle as isize == -1 {
        let error = io::Error::last_os_error();
        let _ = fs::remove_dir(source);
        return Err(format!(
            "Cannot open folder for junction {}: {}",
            source, error
        ));
    }
    let substitute: Vec<u16> = format!(r"\??\{target}").encode_utf16().collect();
    let print: Vec<u16> = target.encode_utf16().collect();
    let sub_bytes: Vec<u8> = substitute.iter().flat_map(|u| u.to_le_bytes()).collect();
    let pr_bytes: Vec<u8> = print.iter().flat_map(|u| u.to_le_bytes()).collect();
    let substitute_bytes = sub_bytes.len();
    let print_offset = substitute_bytes + 2;
    let print_bytes = pr_bytes.len();
    let path_bytes = print_offset + print_bytes + 2;
    let data_length = 8 + path_bytes;
    let mut buffer = vec![0u8; 16 + path_bytes];
    buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer[4..6].copy_from_slice(&(data_length as u16).to_le_bytes());
    buffer[8..10].copy_from_slice(&0u16.to_le_bytes());
    buffer[10..12].copy_from_slice(&(substitute_bytes as u16).to_le_bytes());
    buffer[12..14].copy_from_slice(&(print_offset as u16).to_le_bytes());
    buffer[14..16].copy_from_slice(&(print_bytes as u16).to_le_bytes());
    buffer[16..16 + sub_bytes.len()].copy_from_slice(&sub_bytes);
    buffer[16 + print_offset..16 + print_offset + pr_bytes.len()].copy_from_slice(&pr_bytes);
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    };
    let error = io::Error::last_os_error();
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        let _ = fs::remove_dir(source);
        return Err(format!("Cannot create junction {}: {}", source, error));
    }
    Ok(())
}

fn remove_junction(source: &str) -> Result<(), String> {
    let name = wide_path(source);
    if unsafe { RemoveDirectoryW(name.as_ptr()) } == 0 {
        return Err(format!(
            "Cannot remove junction {}: {}",
            source,
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn backup_ready(backup: &str) -> Result<bool, String> {
    match fs::symlink_metadata(backup) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Cannot inspect backup {}: {error}", backup)),
        Ok(meta) => {
            if is_reparse(&meta) || !meta.is_dir() {
                return Err(format!("Backup path is not a regular folder: {backup}"));
            }
            Ok(true)
        }
    }
}

fn ensure_target(target: &str) -> Result<bool, String> {
    // The mount creates Folders. The watchdog cannot create children at the drive root.
    let parent = Path::new(target)
        .parent()
        .ok_or("Missing RAM folder parent")?;
    let meta = fs::symlink_metadata(parent)
        .map_err(|error| format!("Cannot inspect target parent {}: {error}", parent.display()))?;
    if is_reparse(&meta) || !meta.is_dir() {
        return Err(format!(
            "Expected a regular RAM folder at {}",
            parent.display()
        ));
    }
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if is_reparse(&meta) || !meta.is_dir() {
                return Err(format!("RAM disk target is not a regular folder: {target}"));
            }
            return Ok(false);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Cannot inspect target {target}: {error}")),
    }
    fs::create_dir(target).map_err(|error| format!("Cannot create target {target}: {error}"))?;
    Ok(true)
}

fn apply_path(source: &str, target: &str, backup: &str) -> Result<(bool, bool), String> {
    let state = inspect_source(source)?;
    let parent = Path::new(source)
        .parent()
        .ok_or("Redirect folder has no parent")?;
    let parent_meta = fs::symlink_metadata(parent)
        .map_err(|error| format!("Parent folder {} is unavailable: {error}", parent.display()))?;
    if is_reparse(&parent_meta) || !parent_meta.is_dir() {
        return Err(format!(
            "Parent folder must be a regular folder: {}",
            parent.display()
        ));
    }
    // An active junction resolves to the RAM volume, not the volume hosting the link.
    runtime::ensure_local_ntfs(parent).map_err(|e| e.to_string())?;
    runtime::reject_reparse_components(parent).map_err(|e| e.to_string())?;
    match state {
        SourceState::Junction(actual) => {
            if !same_target(&actual, target) {
                return Err(format!(
                    "{} is a different junction (to {}); refusing to replace it",
                    source, actual
                ));
            }
            if backup_ready(backup)? {
                match fs::symlink_metadata(target) {
                    Ok(meta) if !is_reparse(&meta) && meta.is_dir() => {}
                    Ok(_) => return Err(format!("RAM disk target is not a regular folder: {target}")),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        return Err(format!(
                            "Stale redirect junction {} points to missing RAM target {} while backup {} exists; restore required",
                            source, target, backup
                        ));
                    }
                    Err(error) => return Err(format!("Cannot inspect target {target}: {error}")),
                }
            }
            ensure_target(target)?;
            return Ok((false, true));
        }
        SourceState::OtherReparse => {
            return Err(format!(
                "{} is a reparse point that RAMDisk does not manage",
                source
            ));
        }
        SourceState::NormalDir => {
            if backup_ready(backup)? {
                return Err(format!("Backup folder already exists: {backup}"));
            }
        }
        SourceState::Missing => {
            if backup_ready(backup)? {
                return Err(format!("Backup exists but {} is missing: {backup}", source));
            }
        }
    }
    let target_created = ensure_target(target)?;
    if matches!(state, SourceState::Missing) {
        if let Err(error) = create_junction(source, target) {
            if target_created {
                let _ = fs::remove_dir(target);
            }
            return Err(error);
        }
        return Ok((true, true));
    }
    if let Err(error) = fs::rename(source, backup) {
        if target_created {
            let _ = fs::remove_dir(target);
        }
        return Err(format!(
            "Cannot move {} aside (close programs using it): {error}",
            source
        ));
    }
    if let Err(error) = create_junction(source, target) {
        let rollback = fs::rename(backup, source);
        let cleanup = if target_created {
            fs::remove_dir(target)
        } else {
            Ok(())
        };
        return Err(match (rollback, cleanup) {
            (Ok(()), Ok(())) => error,
            (rollback, cleanup) => format!(
                "{error}; rollback failed (backup remains at {backup}): rename={:?}, cleanup={:?}",
                rollback.err().map(|e| e.to_string()),
                cleanup.err().map(|e| e.to_string())
            ),
        });
    }
    Ok((true, true))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn relative_within(root: &Path, candidate: &Path) -> Option<PathBuf> {
    let root_components: Vec<Component<'_>> = root.components().collect();
    let candidate_components: Vec<Component<'_>> = candidate.components().collect();
    if candidate_components.len() < root_components.len() {
        return None;
    }
    for (root_part, candidate_part) in root_components
        .iter()
        .zip(candidate_components.iter())
    {
        if !root_part
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&candidate_part.as_os_str().to_string_lossy())
        {
            return None;
        }
    }
    let mut relative = PathBuf::new();
    for component in &candidate_components[root_components.len()..] {
        relative.push(component.as_os_str());
    }
    Some(relative)
}

fn normalize_reparse_text(text: &str) -> String {
    let text = text.trim_matches('\0');
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\??\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    if let Some(rest) = text.strip_prefix(r"\??\") {
        return rest.to_string();
    }
    text.to_string()
}

fn read_reparse_target(path: &Path) -> Result<String, String> {
    let text = path
        .to_str()
        .ok_or_else(|| format!("Non-Unicode reparse point path: {}", path.display()))?;
    if let Some(target) = read_junction_target(text)? {
        return Ok(target);
    }
    match fs::read_link(path) {
        Ok(target) => {
            let target = target.to_string_lossy();
            let normalized = normalize_reparse_text(&target);
            if normalized.is_empty() {
                return Err(format!("Reparse point {} has an empty target", path.display()));
            }
            Ok(normalized)
        }
        Err(error) => Err(format!(
            "Unsupported or unreadable reparse point {}: {error}",
            path.display()
        )),
    }
}

fn has_staging_component(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(name) => name
            .to_string_lossy()
            .to_ascii_lowercase()
            .starts_with(".staging-"),
        _ => false,
    })
}

fn push_queue_path(queue: &mut VecDeque<OsString>, path: &Path) {
    for component in path.components() {
        if let Component::Normal(name) = component {
            queue.push_back(name.to_os_string());
        }
    }
}

fn resolve_restore_queue(
    mut queue: VecDeque<OsString>,
    source_root: &Path,
    backup_root: &Path,
    origin_link: &Path,
    mut depth: usize,
) -> Result<(), String> {
    let mut current = PathBuf::new();
    while let Some(component) = queue.pop_front() {
        let next = current.join(&component);
        let mapped = backup_root.join(&next);
        let meta = match fs::symlink_metadata(&mapped) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(format!(
                    "Restored link {} would be dangling after restore: {}",
                    origin_link.display(),
                    source_root.join(&next).display()
                ));
            }
            Err(error) => {
                return Err(format!(
                    "Cannot verify target of restored link {}: {error}",
                    origin_link.display()
                ));
            }
        };
        if is_reparse(&meta) {
            depth += 1;
            if depth > 32 {
                return Err(format!(
                    "Restored link {} is cyclic or too deeply nested",
                    origin_link.display()
                ));
            }
            let target = read_reparse_target(&mapped).map_err(|error| {
                format!(
                    "Cannot resolve link inside restored tree for {}: {error}",
                    origin_link.display()
                )
            })?;
            if target.is_empty() {
                return Err(format!(
                    "Restored link {} has an empty target",
                    origin_link.display()
                ));
            }
            let raw_target = Path::new(&target);
            let logical_link = source_root.join(&next);
            let target_logical = if raw_target.is_absolute() {
                normalize_lexical(raw_target)
            } else if raw_target
                .components()
                .any(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
            {
                return Err(format!(
                    "Restored link {} targets outside the restored folder: {target}",
                    origin_link.display()
                ));
            } else {
                let parent = logical_link.parent().unwrap_or(source_root);
                normalize_lexical(&parent.join(raw_target))
            };
            let target_relative = relative_within(source_root, &target_logical).ok_or_else(|| {
                format!(
                    "Restored link {} targets outside the restored folder: {target}",
                    origin_link.display()
                )
            })?;
            if has_staging_component(&target_relative) {
                return Err(format!(
                    "Restored link {} targets a temporary staging path: {target}",
                    origin_link.display()
                ));
            }
            let mut next_queue = VecDeque::new();
            push_queue_path(&mut next_queue, &target_relative);
            next_queue.append(&mut queue);
            queue = next_queue;
            current.clear();
            continue;
        }
        if !queue.is_empty() && !meta.is_dir() {
            return Err(format!(
                "Restored link {} targets a path that is not a folder: {}",
                origin_link.display(),
                source_root.join(&next).display()
            ));
        }
        current = next;
    }
    Ok(())
}

fn validate_restore_link(
    link_path: &Path,
    link_relative: &Path,
    source_root: &Path,
    backup_root: &Path,
) -> Result<(), String> {
    let target = read_reparse_target(link_path)?;
    if target.is_empty() {
        return Err(format!(
            "Restored link {} has an empty target",
            link_path.display()
        ));
    }
    let raw_target = Path::new(&target);
    let logical_link = source_root.join(link_relative);
    let target_logical = if raw_target.is_absolute() {
        normalize_lexical(raw_target)
    } else if raw_target
        .components()
        .any(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
    {
        return Err(format!(
            "Restored link {} targets outside the restored folder: {target}",
            link_path.display()
        ));
    } else {
        let parent = logical_link.parent().unwrap_or(source_root);
        normalize_lexical(&parent.join(raw_target))
    };
    let relative_target = relative_within(source_root, &target_logical).ok_or_else(|| {
        format!(
            "Restored link {} targets outside the restored folder: {target}",
            link_path.display()
        )
    })?;
    if has_staging_component(&relative_target) {
        return Err(format!(
            "Restored link {} targets a temporary staging path: {target}",
            link_path.display()
        ));
    }
    let mut queue = VecDeque::new();
    push_queue_path(&mut queue, &relative_target);
    resolve_restore_queue(queue, source_root, backup_root, link_path, 0)
}

fn validate_restore_tree(source: &str, backup: &str) -> Result<(), String> {
    let source_root = normalize_lexical(Path::new(source));
    let backup_root = normalize_lexical(Path::new(backup));
    let mut stack = vec![backup_root.clone()];
    while let Some(directory) = stack.pop() {
        let entries = fs::read_dir(&directory).map_err(|error| {
            format!("Cannot read backup folder {}: {error}", directory.display())
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                format!("Cannot read backup folder {}: {error}", directory.display())
            })?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|error| format!("Cannot inspect backup entry {}: {error}", path.display()))?;
            let relative = path
                .strip_prefix(&backup_root)
                .map_err(|error| format!("Invalid backup path {}: {error}", path.display()))?;
            if is_reparse(&meta) {
                validate_restore_link(&path, relative, &source_root, &backup_root)?;
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(())
}

fn restore_path(source: &str, target: &str, backup: &str) -> Result<(bool, bool), String> {
    let state = inspect_source(source)?;
    let backup_exists = backup_ready(backup)?;
    match state {
        SourceState::Junction(actual) => {
            if !same_target(&actual, target) {
                return Err(format!(
                    "{} is a different junction (to {}); refusing to remove it",
                    source, actual
                ));
            }
            remove_junction(source)?;
            if backup_exists {
                validate_restore_tree(source, backup).map_err(|error| {
                    format!("{error}; backup preserved at {backup}")
                })?;
                fs::rename(backup, source).map_err(|error| {
                    format!(
                        "Junction removed, but restoring backup {} failed: {error}",
                        backup
                    )
                })?;
            } else {
                fs::create_dir(source).map_err(|error| {
                    format!(
                        "Junction removed, but recreating {} failed: {error}",
                        source
                    )
                })?;
            }
            Ok((true, false))
        }
        SourceState::Missing => {
            if backup_exists {
                validate_restore_tree(source, backup).map_err(|error| {
                    format!("{error}; backup preserved at {backup}")
                })?;
                fs::rename(backup, source)
                    .map_err(|error| format!("Cannot restore backup {}: {error}", backup))?;
                Ok((true, false))
            } else {
                Ok((false, false))
            }
        }
        SourceState::NormalDir => {
            if backup_exists {
                return Err(format!(
                    "{} is a normal folder while backup {} also exists; refusing to overwrite either",
                    source, backup
                ));
            }
            Ok((false, false))
        }
        SourceState::OtherReparse => {
            if backup_exists {
                return Err(format!(
                    "{} is an unmanaged reparse point while backup {} exists; refusing to touch either",
                    source, backup
                ));
            }
            Ok((false, false))
        }
    }
}

fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse(&meta) {
        return if meta.is_dir() {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        };
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path())?;
        }
        if meta.permissions().readonly() {
            let mut permissions = meta.permissions();
            permissions.set_readonly(false);
            let _ = fs::set_permissions(path, permissions);
        }
        fs::remove_dir(path)
    } else {
        if meta.permissions().readonly() {
            let mut permissions = fs::metadata(path)?.permissions();
            permissions.set_readonly(false);
            fs::set_permissions(path, permissions)?;
        }
        fs::remove_file(path)
    }
}

fn cleanup_unused_targets_in(root: &Path, allowed: &HashSet<String>, outcome: &mut Outcome) {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            outcome
                .errors
                .push(format!("Cannot scan RAM target folder {}: {error}", root.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                outcome
                    .errors
                    .push(format!("Cannot scan RAM target folder {}: {error}", root.display()));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if allowed.contains(&name) {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) => {
                outcome.errors.push(format!(
                    "Cannot inspect unused RAM disk target {}: {error}",
                    path.display()
                ));
                continue;
            }
        };
        if is_reparse(&meta) || !meta.is_dir() {
            continue;
        }
        match remove_tree(&path) {
            Ok(()) => outcome.changed += 1,
            Err(error) => outcome.errors.push(format!(
                "Cannot remove unused RAM disk target {}: {error}",
                path.display()
            )),
        }
    }
}

fn cleanup_unused_targets(config: &Config, outcome: &mut Outcome) {
    let allowed: HashSet<String> = config
        .redirect_folders
        .iter()
        .filter_map(|folder| target_path(config, folder).ok())
        .filter_map(|target| {
            Path::new(&target)
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
        })
        .collect();
    cleanup_unused_targets_in(Path::new(&folders_root(config)), &allowed, outcome);
}

pub fn apply_all(config: &Config) -> Outcome {
    let mut outcome = Outcome::default();
    for folder in &config.redirect_folders {
        outcome.events.push(format!("Apply start: {folder}"));
        let result = (|| -> Result<(bool, bool), String> {
            let source = validate_source(folder, config)?;
            let target = target_path(config, &source)?;
            let backup = backup_path(&source)?;
            apply_path(&source, &target, &backup)
        })();
        match result {
            Ok((changed, active)) => {
                if changed {
                    outcome.changed += 1;
                }
                if active {
                    outcome.active += 1;
                }
                outcome.events.push(format!(
                    "Apply complete: {folder} (changed={changed}, active={active})"
                ));
            }
            Err(error) => {
                outcome.events.push(format!("Apply failed: {folder}: {error}"));
                outcome.errors.push(format!("{folder}: {error}"));
                outcome.failed_folders.push(folder.clone());
            }
        }
    }
    outcome
}

pub fn folders_to_restore(config: &Config) -> Vec<String> {
    let mut folders = Vec::new();
    for folder in config
        .redirect_folders
        .iter()
        .chain(&config.pending_redirect_restore)
    {
        if !folders
            .iter()
            .any(|existing: &String| same_redirect_folder(existing, folder))
        {
            folders.push(folder.clone());
        }
    }
    folders
}

pub fn restore_all(config: &Config) -> Outcome {
    let mut outcome = Outcome::default();
    for folder in &folders_to_restore(config) {
        outcome.events.push(format!("Restore start: {folder}"));
        let result = (|| -> Result<(bool, bool), String> {
            let source = normalize_redirect_folder(folder)?;
            let target = target_path(config, &source)?;
            let backup = backup_path(&source)?;
            restore_path(&source, &target, &backup)
        })();
        match result {
            Ok((changed, active)) => {
                if changed {
                    outcome.changed += 1;
                }
                if active {
                    outcome.active += 1;
                }
                outcome.events.push(format!(
                    "Restore complete: {folder} (changed={changed}, active={active})"
                ));
            }
            Err(error) => {
                outcome
                    .events
                    .push(format!("Restore failed: {folder}: {error}"));
                outcome.errors.push(format!("{folder}: {error}"));
                outcome.failed_folders.push(folder.clone());
            }
        }
    }
    outcome
}

fn reconcile_with(
    previous: &Config,
    current: &Config,
    restore: impl FnOnce(&Config) -> Outcome,
    apply: impl FnOnce(&Config) -> Outcome,
) -> Outcome {
    let mut outcome = Outcome::default();
    if !previous.same_except_redirect_folders(current) {
        outcome
            .errors
            .push("Only folder settings can be reconciled while the RAM disk is running".into());
        return outcome;
    }

    let mut removed = previous.clone();
    removed.redirect_folders.retain(|folder| {
        !current
            .redirect_folders
            .iter()
            .any(|active| same_redirect_folder(active, folder))
    });
    removed.pending_redirect_restore.retain(|folder| {
        !current
            .redirect_folders
            .iter()
            .any(|active| same_redirect_folder(active, folder))
    });
    for folder in &current.pending_redirect_restore {
        if !current
            .redirect_folders
            .iter()
            .any(|active| same_redirect_folder(active, folder))
            && !removed
                .pending_redirect_restore
                .iter()
                .any(|pending| same_redirect_folder(pending, folder))
        {
            removed.pending_redirect_restore.push(folder.clone());
        }
    }
    outcome = restore(&removed);
    if !outcome.is_ok() {
        return outcome;
    }

    let applied = apply(current);
    outcome.changed += applied.changed;
    outcome.active = applied.active;
    outcome.errors.extend(applied.errors);
    outcome.failed_folders.extend(applied.failed_folders);
    outcome.events.extend(applied.events);
    outcome
}

pub fn reconcile(previous: &Config, current: &Config) -> Outcome {
    let mut outcome = reconcile_with(previous, current, restore_all, apply_all);
    if outcome.is_ok() {
        cleanup_unused_targets(current, &mut outcome);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ramdisk-redirect-{name}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn junction_roundtrip_preserves_original_folder_and_restores_backup() {
        let root = scratch("roundtrip");
        junction_roundtrip(&root, &root.join("target"));
    }

    #[test]
    #[ignore = "requires a mounted R: RAM disk with a protected root"]
    fn live_ram_folder_roundtrip() {
        let root = scratch("live");
        let target = Path::new(r"R:\Folders").join(root.file_name().unwrap());
        assert!(!target.try_exists().unwrap());
        junction_roundtrip(&root, &target);
        fs::remove_dir(&target).unwrap();
    }

    fn junction_roundtrip(root: &Path, target_dir: &Path) {
        let source_dir = root.join("source");
        let backup_dir = root.join("source.ramdisk-backup");
        fs::create_dir(&source_dir).unwrap();
        fs::write(source_dir.join("original.txt"), b"original").unwrap();
        let source = source_dir.to_string_lossy().into_owned();
        let target = target_dir.to_string_lossy().into_owned();
        let backup = backup_dir.to_string_lossy().into_owned();

        let (changed, active) = apply_path(&source, &target, &backup).unwrap();
        assert!(changed && active);
        assert!(backup_dir.join("original.txt").is_file());
        fs::write(source_dir.join("new.txt"), b"ram").unwrap();
        assert!(target_dir.join("new.txt").is_file());
        fs::remove_file(target_dir.join("new.txt")).unwrap();
        let (changed, active) = apply_path(&source, &target, &backup).unwrap();
        assert!(!changed && active);

        let (changed, active) = restore_path(&source, &target, &backup).unwrap();
        assert!(changed && !active);
        assert!(!is_reparse(&fs::symlink_metadata(&source_dir).unwrap()));
        assert_eq!(
            fs::read(source_dir.join("original.txt")).unwrap(),
            b"original"
        );
        assert!(!source_dir.join("new.txt").exists());
        assert!(!backup_dir.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_source_is_recreated_on_restore() {
        let root = scratch("missing");
        let source_dir = root.join("source");
        let target_dir = root.join("target");
        let backup_dir = root.join("source.ramdisk-backup");
        fs::create_dir(&target_dir).unwrap();
        let source = source_dir.to_string_lossy().into_owned();
        let target = target_dir.to_string_lossy().into_owned();
        let backup = backup_dir.to_string_lossy().into_owned();
        let (changed, active) = apply_path(&source, &target, &backup).unwrap();
        assert!(changed && active);
        assert_eq!(
            read_junction_target(&source).unwrap().as_deref(),
            Some(target.as_str())
        );
        let (changed, _) = restore_path(&source, &target, &backup).unwrap();
        assert!(changed);
        assert!(source_dir.is_dir() && !is_reparse(&fs::symlink_metadata(&source_dir).unwrap()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_rejects_staging_and_dangling_links_and_preserves_backup() {
        let root = scratch("restore-links");
        let source_dir = root.join("source");
        let backup_dir = PathBuf::from(backup_path(&source_dir.to_string_lossy()).unwrap());
        let source = source_dir.to_string_lossy().into_owned();
        let backup = backup_dir.to_string_lossy().into_owned();
        let target = root.join("target").to_string_lossy().into_owned();
        fs::create_dir(&backup_dir).unwrap();
        create_junction(
            &backup_dir.join("staging-link").to_string_lossy(),
            &source_dir.join(".staging-old").to_string_lossy(),
        )
        .unwrap();
        let error = restore_path(&source, &target, &backup).unwrap_err();
        assert!(error.contains("staging"), "{error}");
        assert!(backup_dir.is_dir());
        assert!(!source_dir.exists());

        remove_junction(&backup_dir.join("staging-link").to_string_lossy()).unwrap();
        assert_eq!(restore_path(&source, &target, &backup).unwrap(), (true, false));
        assert_eq!(restore_path(&source, &target, &backup).unwrap(), (false, false));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_rejects_dangling_and_outside_links_preserving_backup() {
        let root = scratch("restore-dangling");
        let source_dir = root.join("source");
        let backup_dir = PathBuf::from(backup_path(&source_dir.to_string_lossy()).unwrap());
        let source = source_dir.to_string_lossy().into_owned();
        let backup = backup_dir.to_string_lossy().into_owned();
        let target = root.join("target").to_string_lossy().into_owned();
        fs::create_dir(&backup_dir).unwrap();
        create_junction(
            &backup_dir.join("missing-link").to_string_lossy(),
            &source_dir.join("missing").to_string_lossy(),
        )
        .unwrap();
        let error = restore_path(&source, &target, &backup).unwrap_err();
        assert!(error.contains("dangling"), "{error}");
        assert!(backup_dir.is_dir() && !source_dir.exists());

        remove_junction(&backup_dir.join("missing-link").to_string_lossy()).unwrap();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        create_junction(
            &backup_dir.join("outside-link").to_string_lossy(),
            &outside.to_string_lossy(),
        )
        .unwrap();
        let error = restore_path(&source, &target, &backup).unwrap_err();
        assert!(error.contains("outside"), "{error}");
        assert!(backup_dir.is_dir() && !source_dir.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_allows_internal_link_and_reports_failed_folders_and_events() {
        let root = scratch("restore-internal");
        let source_dir = root.join("source");
        let backup_dir = PathBuf::from(backup_path(&source_dir.to_string_lossy()).unwrap());
        fs::create_dir_all(backup_dir.join("real")).unwrap();
        fs::write(backup_dir.join("real").join("data.txt"), b"ok").unwrap();
        create_junction(
            &backup_dir.join("link").to_string_lossy(),
            &source_dir.join("real").to_string_lossy(),
        )
        .unwrap();
        let config = Config {
            redirect_folders: vec![source_dir.to_string_lossy().into_owned()],
            ..Config::default()
        };
        let outcome = restore_all(&config);
        assert!(outcome.is_ok(), "{:?}", outcome.errors);
        assert!(outcome.events.iter().any(|event| event.starts_with("Restore start:")));
        assert!(outcome.events.iter().any(|event| event.starts_with("Restore complete:")));
        assert!(source_dir.join("real").join("data.txt").is_file());
        assert!(read_junction_target(&source_dir.join("link").to_string_lossy())
            .unwrap()
            .is_some());
        let _ = fs::remove_dir_all(&root);

        let root = scratch("restore-failure-events");
        let source_dir = root.join("source");
        let backup_dir = PathBuf::from(backup_path(&source_dir.to_string_lossy()).unwrap());
        fs::create_dir(&backup_dir).unwrap();
        create_junction(
            &backup_dir.join("outside-link").to_string_lossy(),
            &root.to_string_lossy(),
        )
        .unwrap();
        let config = Config {
            redirect_folders: vec![source_dir.to_string_lossy().into_owned()],
            ..Config::default()
        };
        let outcome = restore_all(&config);
        assert!(!outcome.is_ok());
        assert_eq!(outcome.failed_folders.len(), 1);
        assert!(outcome.events.iter().any(|event| event.starts_with("Restore failed:")));
        assert!(backup_dir.is_dir());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_restore_of_stale_junction_removes_junction_and_preserves_backup() {
        let root = scratch("restore-junction-failure");
        let source_dir = root.join("source");
        let backup_dir = PathBuf::from(backup_path(&source_dir.to_string_lossy()).unwrap());
        let target_dir = root.join("target");
        fs::create_dir(&backup_dir).unwrap();
        create_junction(
            &backup_dir.join("outside-link").to_string_lossy(),
            &root.to_string_lossy(),
        )
        .unwrap();
        let source = source_dir.to_string_lossy().into_owned();
        let backup = backup_dir.to_string_lossy().into_owned();
        let target = target_dir.to_string_lossy().into_owned();
        create_junction(&source, &target).unwrap();
        let error = restore_path(&source, &target, &backup).unwrap_err();
        assert!(error.contains("outside"), "{error}");
        assert!(fs::symlink_metadata(&source_dir).is_err());
        assert!(backup_dir.is_dir());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_validates_chained_internal_links_and_rejects_cycles() {
        let root = scratch("restore-link-chain");
        let source_dir = root.join("source");
        let backup_dir = PathBuf::from(backup_path(&source_dir.to_string_lossy()).unwrap());
        fs::create_dir_all(backup_dir.join("real")).unwrap();
        fs::write(backup_dir.join("real").join("data.txt"), b"ok").unwrap();
        let source = source_dir.to_string_lossy().into_owned();
        create_junction(
            &backup_dir.join("first").to_string_lossy(),
            &source_dir.join("real").to_string_lossy(),
        )
        .unwrap();
        create_junction(
            &backup_dir.join("second").to_string_lossy(),
            &source_dir.join("first").to_string_lossy(),
        )
        .unwrap();
        let config = Config {
            redirect_folders: vec![source.clone()],
            ..Config::default()
        };
        let outcome = restore_all(&config);
        assert!(outcome.is_ok(), "{:?}", outcome.errors);
        assert!(source_dir.join("real").join("data.txt").is_file());
        assert_eq!(
            read_junction_target(&source_dir.join("second").to_string_lossy()).unwrap(),
            Some(source_dir.join("first").to_string_lossy().into_owned())
        );

        let cyclic_root = scratch("restore-link-cycle");
        let cyclic_source_dir = cyclic_root.join("source");
        let cyclic_backup_dir = PathBuf::from(
            backup_path(&cyclic_source_dir.to_string_lossy()).unwrap(),
        );
        fs::create_dir(&cyclic_backup_dir).unwrap();
        create_junction(
            &cyclic_backup_dir.join("one").to_string_lossy(),
            &cyclic_source_dir.join("two").to_string_lossy(),
        )
        .unwrap();
        create_junction(
            &cyclic_backup_dir.join("two").to_string_lossy(),
            &cyclic_source_dir.join("one").to_string_lossy(),
        )
        .unwrap();
        let cyclic_config = Config {
            redirect_folders: vec![cyclic_source_dir.to_string_lossy().into_owned()],
            ..Config::default()
        };
        let outcome = restore_all(&cyclic_config);
        assert!(!outcome.is_ok());
        assert!(outcome
            .errors
            .iter()
            .any(|error| error.contains("cyclic")));
        assert!(!cyclic_source_dir.exists());
        assert!(cyclic_backup_dir.is_dir());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&cyclic_root);
    }

    #[test]
    fn repeated_restart_restores_backup_idempotently() {
        let root = scratch("repeated-restart");
        let source_dir = root.join("source");
        let target_dir = root.join("target");
        let backup_dir = root.join("source.ramdisk-backup");
        fs::create_dir(&source_dir).unwrap();
        fs::write(source_dir.join("original.txt"), b"original").unwrap();
        let source = source_dir.to_string_lossy().into_owned();
        let target = target_dir.to_string_lossy().into_owned();
        let backup = backup_dir.to_string_lossy().into_owned();
        for _ in 0..3 {
            assert_eq!(apply_path(&source, &target, &backup).unwrap(), (true, true));
            assert!(backup_dir.join("original.txt").is_file());
            assert_eq!(restore_path(&source, &target, &backup).unwrap(), (true, false));
            assert_eq!(fs::read(source_dir.join("original.txt")).unwrap(), b"original");
            assert!(!backup_dir.exists());
            assert_eq!(restore_path(&source, &target, &backup).unwrap(), (false, false));
            if target_dir.exists() {
                fs::remove_dir_all(&target_dir).unwrap();
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_all_records_failed_folders_and_events() {
        let config = Config {
            redirect_folders: vec![r"R:\Forbidden".into()],
            ..Config::default()
        };
        let outcome = apply_all(&config);
        assert!(!outcome.is_ok());
        assert_eq!(outcome.failed_folders, vec![r"R:\Forbidden".to_string()]);
        assert!(outcome
            .events
            .iter()
            .any(|event| event.starts_with("Apply failed: R:\\Forbidden")));
    }

    #[test]
    fn apply_refuses_stale_junction_to_missing_target_with_backup() {
        let root = scratch("stale-junction");
        let source_dir = root.join("source");
        let target_dir = root.join("target-missing");
        let backup_dir = root.join("source.ramdisk-backup");
        fs::create_dir(&backup_dir).unwrap();
        fs::write(backup_dir.join("original.txt"), b"original").unwrap();
        let source = source_dir.to_string_lossy().into_owned();
        let target = target_dir.to_string_lossy().into_owned();
        let backup = backup_dir.to_string_lossy().into_owned();
        create_junction(&source, &target).unwrap();
        let error = apply_path(&source, &target, &backup).unwrap_err();
        assert!(error.contains("Stale redirect junction"), "{error}");
        assert!(backup_dir.join("original.txt").is_file());
        assert!(!target_dir.exists());
        remove_junction(&source).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_restore_recovers_original_folder_contents() {
        let root = scratch("pending-restore");
        let source_dir = root.join("source");
        let backup_dir = PathBuf::from(backup_path(&source_dir.to_string_lossy()).unwrap());
        fs::create_dir(&backup_dir).unwrap();
        fs::write(backup_dir.join("original.txt"), b"original").unwrap();

        let config = Config {
            pending_redirect_restore: vec![source_dir.to_string_lossy().into_owned()],
            ..Config::default()
        };
        let outcome = restore_all(&config);
        assert!(outcome.is_ok(), "{:?}", outcome.errors);
        assert_eq!(outcome.changed, 1);
        assert_eq!(
            fs::read(source_dir.join("original.txt")).unwrap(),
            b"original"
        );
        assert!(!backup_dir.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_lookup_maps_and_nested_redirects() {
        let mut config = Config::default();
        config.redirect_folders = vec![r"C:\Cache".into(), r"c:\cache\child".into()];
        assert!(validate_config(&config).is_err());
        let mut config = Config::default();
        config.redirect_folders = vec![r"R:\Something".into()];
        assert!(validate_config(&config).is_err());
        let mut config = Config::default();
        config.pending_redirect_restore = vec![r"R:\Something".into()];
        assert!(validate_config(&config).is_err());
        config.pending_redirect_restore = vec![r"C:\Windows\System32".into()];
        assert!(validate_config(&config).is_err());
    }

    #[test]
    fn rejects_protected_locations_but_allows_cache_descendants() {
        let config = Config::default();
        assert!(validate_source(r"C:\Windows\System32", &config).is_err());
        assert!(validate_source(r"C:\Program Files\SomeApp", &config).is_err());
        assert!(validate_source(r"C:\ProgramData\SomeApp", &config).is_err());
        let profile = runtime::profile_dir().unwrap();
        let profile_text = profile.to_string_lossy().into_owned();
        assert!(validate_source(&profile_text, &config).is_err());
        assert!(validate_source(&profile.join("AppData").to_string_lossy(), &config).is_err());
        assert!(validate_source(&profile.join("Documents").to_string_lossy(), &config).is_err());
        let ok = profile
            .join("AppData")
            .join("Local")
            .join("Google")
            .join("Chrome")
            .join("User Data")
            .join("Default")
            .join("Cache");
        assert!(validate_source(&ok.to_string_lossy(), &config).is_ok());
    }

    #[test]
    fn folders_to_restore_deduplicates_active_and_pending_paths() {
        let config = Config {
            redirect_folders: vec![r"C:\Cache".into(), r"D:\Active".into()],
            pending_redirect_restore: vec![r"c:\cache\".into(), r"E:\Removed".into()],
            ..Config::default()
        };
        assert_eq!(
            folders_to_restore(&config),
            vec![
                r"C:\Cache".to_string(),
                r"D:\Active".to_string(),
                r"E:\Removed".to_string()
            ]
        );
    }

    #[test]
    fn backup_naming_is_deterministic_and_path_specific() {
        let a = backup_path(r"C:\Work\Cache").unwrap();
        let b = backup_path(r"c:\work\cache\").unwrap();
        let c = backup_path(r"D:\Work\Cache").unwrap();
        assert_eq!(a.to_lowercase(), b.to_lowercase());
        assert_ne!(a.to_lowercase(), c.to_lowercase());
    }

    #[test]
    fn reconcile_restores_removed_folders_before_applying_desired_folders() {
        let previous = Config {
            redirect_folders: vec![r"C:\OldCache".into()],
            ..Config::default()
        };
        let current = Config {
            redirect_folders: vec![r"D:\NewCache".into()],
            ..previous.clone()
        };
        let calls = std::cell::RefCell::new(Vec::new());
        let outcome = reconcile_with(
            &previous,
            &current,
            |removed| {
                calls
                    .borrow_mut()
                    .push(("restore", removed.redirect_folders.clone()));
                Outcome::default()
            },
            |desired| {
                calls
                    .borrow_mut()
                    .push(("apply", desired.redirect_folders.clone()));
                Outcome {
                    active: 1,
                    ..Outcome::default()
                }
            },
        );
        assert!(outcome.is_ok());
        assert_eq!(
            calls.into_inner(),
            vec![
                ("restore", vec![r"C:\OldCache".into()]),
                ("apply", vec![r"D:\NewCache".into()])
            ]
        );
    }

    #[test]
    fn reconcile_retries_after_restore_failure_without_applying_new_folders() {
        let previous = Config {
            redirect_folders: vec![r"C:\OldCache".into()],
            ..Config::default()
        };
        let current = Config {
            redirect_folders: Vec::new(),
            ..previous.clone()
        };
        let apply_calls = std::cell::Cell::new(0);
        let first = reconcile_with(
            &previous,
            &current,
            |_| Outcome {
                errors: vec!["folder is busy".into()],
                ..Outcome::default()
            },
            |_| {
                apply_calls.set(apply_calls.get() + 1);
                Outcome::default()
            },
        );
        assert!(!first.is_ok());
        assert_eq!(apply_calls.get(), 0);

        let retry = reconcile_with(
            &previous,
            &current,
            |_| Outcome::default(),
            |_| {
                apply_calls.set(apply_calls.get() + 1);
                Outcome::default()
            },
        );
        assert!(retry.is_ok());
        assert_eq!(apply_calls.get(), 1);
    }

    #[test]
    fn reconcile_does_not_restore_reselected_pending_folders() {
        let previous = Config {
            redirect_folders: vec![r"C:\Active".into()],
            pending_redirect_restore: vec![r"C:\Active".into(), r"D:\Removed".into()],
            ..Config::default()
        };
        let current = Config {
            redirect_folders: vec![r"c:\active\".into()],
            pending_redirect_restore: vec![r"C:\Active".into(), r"E:\Pending".into()],
            ..previous.clone()
        };
        let restored = std::cell::RefCell::new(Vec::new());
        let outcome = reconcile_with(
            &previous,
            &current,
            |removed| {
                restored.replace(removed.pending_redirect_restore.clone());
                assert!(removed.redirect_folders.is_empty());
                Outcome::default()
            },
            |_| Outcome::default(),
        );
        assert!(outcome.is_ok());
        assert_eq!(
            restored.into_inner(),
            vec![r"D:\Removed".to_string(), r"E:\Pending".to_string()]
        );
    }

    #[test]
    fn unused_target_cleanup_removes_orphans_and_keeps_active_targets() {
        let root = scratch("unused-targets");
        let active = root.join("aaaaaaaaaaaaaaaa");
        let orphan = root.join("bbbbbbbbbbbbbbbb");
        fs::create_dir(&active).unwrap();
        fs::write(active.join("keep.bin"), b"active").unwrap();
        fs::create_dir_all(orphan.join("nested")).unwrap();
        let readonly = orphan.join("nested").join("cache.bin");
        fs::write(&readonly, b"stale").unwrap();
        let mut permissions = fs::metadata(&readonly).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&readonly, permissions).unwrap();

        let allowed = HashSet::from(["aaaaaaaaaaaaaaaa".to_string()]);
        let mut outcome = Outcome::default();
        cleanup_unused_targets_in(&root, &allowed, &mut outcome);

        assert!(outcome.is_ok());
        assert_eq!(outcome.changed, 1);
        assert!(active.join("keep.bin").is_file());
        assert!(!orphan.exists());

        let mut missing = Outcome::default();
        cleanup_unused_targets_in(&root.join("missing"), &allowed, &mut missing);
        assert!(missing.is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn active_target_matches_only_its_configured_junction_target() {
        let root = scratch("active-target");
        let source_dir = root.join("cache");
        let config = Config {
            drive_letter: 'Q',
            ..Config::default()
        };
        let source = source_dir.to_string_lossy().into_owned();
        assert_eq!(active_target(&config, &source).unwrap(), None);

        let expected = target_path(&config, &source).unwrap();
        create_junction(&source, &expected).unwrap();
        assert_eq!(
            active_target(&config, &source).unwrap(),
            Some(expected.clone())
        );
        let other = Config {
            drive_letter: 'Z',
            ..config
        };
        assert_eq!(active_target(&other, &source).unwrap(), None);

        fs::remove_dir(&source_dir).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }
}

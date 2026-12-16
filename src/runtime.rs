use crate::{dependencies, windows::Result};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    ffi::{c_void, OsStr},
    io::{self, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::{Component, Path, PathBuf},
    ptr,
};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const SE_FILE_OBJECT: i32 = 1;
const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
const SE_DACL_PROTECTED: u16 = 0x1000;
const INHERIT_ONLY_ACE: u8 = 0x08;

const FILE_WRITE_DATA: u32 = 0x0000_0002;
const FILE_APPEND_DATA: u32 = 0x0000_0004;
const FILE_WRITE_EA: u32 = 0x0000_0010;
const FILE_DELETE_CHILD: u32 = 0x0000_0040;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
const DELETE: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

const WRITE_MASK: u32 = FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_DELETE_CHILD
    | FILE_WRITE_ATTRIBUTES
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_ALL
    | GENERIC_WRITE
    | MAXIMUM_ALLOWED;
const ANCESTOR_DANGER_MASK: u32 =
    DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | MAXIMUM_ALLOWED;

const DIRECTORY_SDDL: &str =
    "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
const FILE_SDDL: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)";

const ADMIN_SIDS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

const RUNTIME_ENTRIES: [&str; 11] = [
    "ramdisk.exe",
    "memefs-x64.exe",
    "winfsp-x64.dll",
    "manifest.json",
    "ramdisk.exe.tmp",
    "memefs-x64.exe.tmp",
    "winfsp-x64.dll.tmp",
    "manifest.json.tmp",
    "mount-task.xml",
    "watch-task.xml",
    "update-task.xml",
];
const APP_ENTRIES: [&str; 12] = [
    "statistics.csv",
    "ramdisk.exe",
    "ramdisk.ico",
    "unins000.exe",
    "unins000.dat",
    "unins000.msg",
    "runtime",
    "memefs-x64.exe",
    "mount-task.xml",
    "watch-task.xml",
    "ramdisk.exe.tmp",
    "memefs-x64.exe.tmp",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Manifest {
    schema: u32,
    app_dir: String,
    version: String,
    backend_sha256: String,
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    security_descriptor: *mut c_void,
    inherit_handle: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateDirectoryW(name: *const u16, attributes: *const c_void) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetVolumePathNameW(file: *const u16, volume: *mut u16, length: u32) -> i32;
    fn GetVolumeInformationW(
        root: *const u16,
        volume_name: *mut u16,
        volume_name_size: u32,
        serial: *mut u32,
        max_component: *mut u32,
        flags: *mut u32,
        file_system: *mut u16,
        file_system_size: u32,
    ) -> i32;
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

#[link(name = "shell32")]
extern "system" {
    fn SHGetKnownFolderPath(
        id: *const Guid,
        flags: u32,
        token: *mut c_void,
        path: *mut *mut u16,
    ) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(ptr: *mut c_void);
}

#[repr(C)]
struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

#[link(name = "advapi32")]
extern "system" {
    fn GetNamedSecurityInfoW(
        object: *const u16,
        object_type: i32,
        info: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
    fn SetNamedSecurityInfoW(
        object: *mut u16,
        object_type: i32,
        info: u32,
        owner: *mut c_void,
        group: *mut c_void,
        dacl: *mut c_void,
        sacl: *mut c_void,
    ) -> u32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
    fn GetSecurityDescriptorDacl(
        descriptor: *mut c_void,
        present: *mut i32,
        dacl: *mut *mut c_void,
        defaulted: *mut i32,
    ) -> i32;
    fn GetSecurityDescriptorControl(
        descriptor: *mut c_void,
        control: *mut u16,
        revision: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: *mut c_void, string: *mut *mut u16) -> i32;
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

fn wide_mut(value: &OsStr) -> Vec<u16> {
    wide(value)
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn is_reparse(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub(crate) fn reject_reparse_components(path: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_reparse(&meta) {
                    return Err(format!(
                        "Reparse points are not allowed in the installation path: {}",
                        current.display()
                    )
                    .into());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(crate) fn ensure_local_ntfs(path: &Path) -> Result<()> {
    let text = path.to_string_lossy();
    if text.starts_with(r"\\") {
        return Err(format!(
            "Path must be on a local NTFS drive: {}",
            path.display()
        )
        .into());
    }
    let bytes = text.as_bytes();
    if bytes.len() < 3 || bytes[1] != b':' || bytes[2] != b'\\' {
        return Err(format!("Path is not fully qualified: {}", path.display()).into());
    }
    let root = wide(OsStr::new(&text[..3]));
    if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
        return Err(format!(
            "Path must be on a fixed local drive: {}",
            path.display()
        )
        .into());
    }
    let mut volume = vec![0u16; 32768];
    let path_wide = wide(path.as_os_str());
    if unsafe { GetVolumePathNameW(path_wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) } == 0
    {
        return Err(format!("Could not resolve volume for {}: {}", path.display(), io::Error::last_os_error()).into());
    }
    let mut file_system = [0u16; 64];
    if unsafe {
        GetVolumeInformationW(
            volume.as_ptr(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            file_system.as_mut_ptr(),
            file_system.len() as u32,
        )
    } == 0
    {
        return Err(format!(
            "Could not read file system for {}: {}",
            path.display(),
            io::Error::last_os_error()
        )
        .into());
    }
    let len = file_system.iter().position(|&c| c == 0).unwrap_or(file_system.len());
    let name = String::from_utf16_lossy(&file_system[..len]);
    if !name.eq_ignore_ascii_case("NTFS") {
        return Err(format!(
            "NTFS is required; {} uses {name}",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn app_root_from_path(exe: &Path, parent_has_root_exe: bool) -> Result<PathBuf> {
    let exe = strip_verbatim(exe);
    let parent = exe.parent().ok_or("Executable path has no parent folder")?;
    let root = if parent
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("runtime"))
        && parent_has_root_exe
    {
        parent.parent().ok_or("Runtime folder has no application folder")?
    } else {
        parent
    };
    if root.parent().is_none() {
        return Err("RAMDisk cannot run from a drive root".into());
    }
    Ok(root.to_path_buf())
}

fn current_exe_path() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    reject_reparse_components(&exe)?;
    Ok(strip_verbatim(&fs::canonicalize(&exe)?))
}

pub fn app_dir() -> Result<PathBuf> {
    app_dir_for_exe(&current_exe_path()?)
}

fn app_dir_for_exe(exe: &Path) -> Result<PathBuf> {
    let exe = strip_verbatim(exe);
    let parent = exe.parent().ok_or("Executable path has no parent folder")?;
    let grandparent_has_root = parent
        .parent()
        .map(|grandparent| grandparent.join("ramdisk.exe").is_file())
        .unwrap_or(false);
    app_root_from_path(&exe, grandparent_has_root)
}

pub fn runtime_dir_for(app_dir: &Path) -> PathBuf {
    app_dir.join("runtime")
}

pub fn runtime_dir() -> Result<PathBuf> {
    Ok(runtime_dir_for(&app_dir()?))
}

pub fn controller_exe_for(app_dir: &Path) -> PathBuf {
    app_dir.join("ramdisk.exe")
}

pub fn installed_backend_path() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("memefs-x64.exe"))
}

pub fn installed_backend_candidate() -> PathBuf {
    app_dir()
        .map(|app| runtime_dir_for(&app).join("memefs-x64.exe"))
        .unwrap_or_else(|_| PathBuf::from(""))
}

fn known_folder(d1: u32, d2: u16, d3: u16, d4: [u8; 8], name: &str) -> Result<PathBuf> {
    let mut raw = ptr::null_mut();
    let id = Guid { d1, d2, d3, d4 };
    let hr = unsafe { SHGetKnownFolderPath(&id, 0, ptr::null_mut(), &mut raw) };
    if hr < 0 || raw.is_null() {
        if !raw.is_null() {
            unsafe {
                CoTaskMemFree(raw.cast());
            }
        }
        return Err(format!("{name} lookup failed: HRESULT {hr:#x}").into());
    }
    let len = (0..).take_while(|&i| unsafe { *raw.add(i) != 0 }).count();
    let path = PathBuf::from(std::ffi::OsString::from_wide(unsafe {
        std::slice::from_raw_parts(raw, len)
    }));
    unsafe {
        CoTaskMemFree(raw.cast());
    }
    Ok(path)
}

pub fn program_data() -> Result<PathBuf> {
    known_folder(
        0x62ab5d82,
        0xfdc1,
        0x4dc3,
        [0xa9, 0xdd, 0x07, 0x0d, 0x1d, 0x49, 0x5d, 0x97],
        "ProgramData",
    )
}

pub fn program_files() -> Result<PathBuf> {
    known_folder(
        0x905e63b6,
        0xc1bf,
        0x494e,
        [0xb2, 0x9c, 0x65, 0xb7, 0x32, 0xd3, 0xd2, 0x1a],
        "Program Files",
    )
}

pub fn program_files_x86() -> Result<PathBuf> {
    known_folder(
        0x7c5a40ef,
        0xa0fb,
        0x4bfc,
        [0x87, 0x4a, 0xc0, 0xf2, 0xe0, 0xb9, 0xfa, 0x8e],
        "Program Files (x86)",
    )
}

pub fn profile_dir() -> Result<PathBuf> {
    known_folder(
        0x5e6c858f,
        0x0e22,
        0x4760,
        [0x9a, 0xfe, 0xea, 0x33, 0x17, 0xb6, 0x71, 0x73],
        "User profile",
    )
}

pub fn local_app_data() -> Result<PathBuf> {
    known_folder(
        0xf1b32785,
        0x6fba,
        0x4fcf,
        [0x9d, 0x55, 0x7b, 0x8e, 0x7f, 0x15, 0x70, 0x91],
        "Local AppData",
    )
}

pub fn roaming_app_data() -> Result<PathBuf> {
    known_folder(
        0x3eb685db,
        0x65f9,
        0x4cf6,
        [0xa0, 0x3a, 0xe3, 0xef, 0x65, 0x72, 0x9f, 0x3d],
        "Roaming AppData",
    )
}

fn is_allowed_runtime_entry(name: &str) -> bool {
    RUNTIME_ENTRIES
        .iter()
        .any(|allowed| name.eq_ignore_ascii_case(allowed))
}

fn is_allowed_app_entry(name: &str) -> bool {
    APP_ENTRIES
        .iter()
        .any(|allowed| name.eq_ignore_ascii_case(allowed))
}

fn is_admin_sid(sid: &str) -> bool {
    ADMIN_SIDS.contains(&sid)
}

struct SecurityDescriptor(*mut c_void);
impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

fn descriptor_from_sddl(sddl: &str) -> Result<SecurityDescriptor> {
    let sddl = wide(OsStr::new(sddl));
    let mut descriptor = ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(format!(
            "Could not build security descriptor: {}",
            io::Error::last_os_error()
        )
        .into());
    }
    Ok(SecurityDescriptor(descriptor))
}

fn descriptor_dacl(descriptor: *mut c_void) -> Result<*mut c_void> {
    let mut present = 0i32;
    let mut dacl = ptr::null_mut();
    let mut defaulted = 0i32;
    if unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) } == 0
        || present == 0
        || dacl.is_null()
    {
        return Err("Security descriptor has no DACL".into());
    }
    Ok(dacl)
}

fn set_protected_dacl(path: &Path, directory: bool) -> Result<()> {
    let sddl = if directory { DIRECTORY_SDDL } else { FILE_SDDL };
    let descriptor = descriptor_from_sddl(sddl)?;
    let dacl = descriptor_dacl(descriptor.0)?;
    let mut name = wide_mut(path.as_os_str());
    let error = unsafe {
        SetNamedSecurityInfoW(
            name.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        )
    };
    if error != 0 {
        return Err(format!(
            "Could not protect {}: {}",
            path.display(),
            io::Error::from_raw_os_error(error as i32)
        )
        .into());
    }
    Ok(())
}

fn sid_string(sid: *mut c_void) -> Result<String> {
    if sid.is_null() {
        return Err("Security descriptor has no owner".into());
    }
    let mut raw = ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut raw) } == 0 || raw.is_null() {
        return Err(format!("Could not read owner SID: {}", io::Error::last_os_error()).into());
    }
    let len = (0..).take_while(|&i| unsafe { *raw.add(i) != 0 }).count();
    let value = String::from_utf16(&unsafe { std::slice::from_raw_parts(raw, len) })?;
    unsafe {
        LocalFree(raw.cast());
    }
    Ok(value)
}

unsafe fn read_u16(pointer: *const u8) -> u16 {
    u16::from_le_bytes([*pointer, *pointer.add(1)])
}

unsafe fn read_u32(pointer: *const u8) -> u32 {
    u32::from_le_bytes([
        *pointer,
        *pointer.add(1),
        *pointer.add(2),
        *pointer.add(3),
    ])
}

#[derive(Clone, Copy)]
enum AclPolicy {
    Strict { require_protected: bool },
    Ancestor,
}

fn verify_security(path: &Path, policy: AclPolicy) -> Result<()> {
    let name = wide(path.as_os_str());
    let mut owner = ptr::null_mut();
    let mut group = ptr::null_mut();
    let mut dacl = ptr::null_mut();
    let mut sacl = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    let error = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            &mut dacl,
            &mut sacl,
            &mut descriptor,
        )
    };
    if error != 0 {
        return Err(format!(
            "Could not read permissions for {}: {}",
            path.display(),
            io::Error::from_raw_os_error(error as i32)
        )
        .into());
    }
    let _guard = SecurityDescriptor(descriptor);
    let owner = sid_string(owner)?;
    if !is_admin_sid(&owner) {
        return Err(format!(
            "{} is owned by {owner}, not SYSTEM or Administrators. Choose an administrator-protected folder.",
            path.display()
        )
        .into());
    }
    if dacl.is_null() {
        return Err(format!("{} has unrestricted permissions", path.display()).into());
    }
    let mut control = 0u16;
    let mut revision = 0u32;
    if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
        return Err(format!("Could not inspect permissions for {}", path.display()).into());
    }
    if let AclPolicy::Strict {
        require_protected: true,
    } = policy
    {
        if control & SE_DACL_PROTECTED == 0 {
            return Err(format!(
                "{} inherits permissions; it must have a protected DACL",
                path.display()
            )
            .into());
        }
    }
    let base = dacl.cast::<u8>();
    let acl_size = unsafe { read_u16(base.add(2)) } as usize;
    let ace_count = unsafe { read_u16(base.add(4)) } as usize;
    if acl_size < 8 {
        return Err(format!("{} has an invalid DACL", path.display()).into());
    }
    let end = base.wrapping_add(acl_size);
    let mut ace = unsafe { base.add(8) };
    for _ in 0..ace_count {
        if ace >= end || unsafe { ace.add(4) } > end {
            return Err(format!("{} has a truncated DACL", path.display()).into());
        }
        let ace_type = unsafe { *ace };
        let ace_flags = unsafe { *ace.add(1) };
        let ace_size = unsafe { read_u16(ace.add(2)) } as usize;
        if ace_size < 8 || unsafe { ace.add(ace_size) } > end {
            return Err(format!("{} has an invalid ACE", path.display()).into());
        }
        match ace_type {
            0 => {
                if ace_flags & INHERIT_ONLY_ACE == 0 {
                    let mask = unsafe { read_u32(ace.add(4)) };
                    let dangerous = match policy {
                        AclPolicy::Strict { .. } => WRITE_MASK,
                        AclPolicy::Ancestor => ANCESTOR_DANGER_MASK,
                    };
                    if mask & dangerous != 0 {
                        let sid = unsafe { ace.add(8).cast::<c_void>() };
                        let sid = sid_string(sid)?;
                        if !is_admin_sid(&sid) {
                            return Err(format!(
                                "{} grants write or permission changes to {sid}. Choose an administrator-protected folder.",
                                path.display()
                            )
                            .into());
                        }
                    }
                }
            }
            1 | 2 => {}
            other => {
                return Err(format!(
                    "{} has an unsupported ACE type {other}",
                    path.display()
                )
                .into());
            }
        }
        ace = unsafe { ace.add(ace_size) };
    }
    Ok(())
}

fn verify_owner(path: &Path) -> Result<()> {
    let name = wide(path.as_os_str());
    let mut owner = ptr::null_mut();
    let mut group = ptr::null_mut();
    let mut dacl = ptr::null_mut();
    let mut sacl = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    let error = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            &mut dacl,
            &mut sacl,
            &mut descriptor,
        )
    };
    if error != 0 {
        return Err(format!(
            "Could not read owner for {}: {}",
            path.display(),
            io::Error::from_raw_os_error(error as i32)
        )
        .into());
    }
    let _guard = SecurityDescriptor(descriptor);
    let owner = sid_string(owner)?;
    if !is_admin_sid(&owner) {
        return Err(format!(
            "{} is owned by {owner}, not SYSTEM or Administrators. Choose an administrator-protected folder.",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn verify_existing_dir(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse(&meta) || !meta.is_dir() {
        return Err(format!("{} must be a regular directory", path.display()).into());
    }
    ensure_local_ntfs(path)?;
    reject_reparse_components(path)?;
    verify_owner(path)
}

fn ensure_ancestors_safe(path: &Path) -> Result<()> {
    for ancestor in path.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        let meta = fs::symlink_metadata(ancestor)?;
        if is_reparse(&meta) || !meta.is_dir() {
            return Err(format!("Invalid installation ancestor: {}", ancestor.display()).into());
        }
        verify_security(ancestor, AclPolicy::Ancestor)?;
    }
    Ok(())
}

fn create_protected_dir(path: &Path) -> Result<()> {
    let descriptor = descriptor_from_sddl(DIRECTORY_SDDL)?;
    let attributes = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        security_descriptor: descriptor.0,
        inherit_handle: 0,
    };
    let name = wide(path.as_os_str());
    if unsafe { CreateDirectoryW(name.as_ptr(), (&attributes as *const SecurityAttributes).cast()) } == 0 {
        return Err(format!("Could not create {}: {}", path.display(), io::Error::last_os_error()).into());
    }
    if let Err(error) = verify_security(path, AclPolicy::Strict { require_protected: true }) {
        let _ = fs::remove_dir(path);
        return Err(error);
    }
    Ok(())
}

pub fn ensure_protected_dir(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        if let Some(parent) = path.parent() {
            if !parent.is_dir() {
                return Err(format!("Parent folder does not exist: {}", parent.display()).into());
            }
            ensure_local_ntfs(parent)?;
            reject_reparse_components(parent)?;
            ensure_ancestors_safe(parent)?;
        }
        create_protected_dir(path)?;
        ensure_ancestors_safe(path)?;
        return Ok(());
    }
    verify_existing_dir(path)?;
    ensure_ancestors_safe(path)?;
    set_protected_dacl(path, true)?;
    verify_security(path, AclPolicy::Strict { require_protected: true })
}

pub fn verify_existing_file(path: &Path, require_protected: bool) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse(&meta) || !meta.is_file() {
        return Err(format!("{} must be a regular file", path.display()).into());
    }
    verify_security(
        path,
        AclPolicy::Strict {
            require_protected,
        },
    )
}

pub fn protect_existing_file(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse(&meta) || !meta.is_file() {
        return Err(format!("{} must be a regular file", path.display()).into());
    }
    verify_owner(path)?;
    set_protected_dacl(path, false)?;
    verify_security(
        path,
        AclPolicy::Strict {
            require_protected: true,
        },
    )
}

pub(crate) fn write_protected_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or("File path has no parent folder")?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or("Invalid protected file name")?;
    let temporary = parent.join(format!("{name}.tmp"));
    if temporary.try_exists()? {
        let meta = fs::symlink_metadata(&temporary)?;
        if is_reparse(&meta) || !meta.is_file() {
            return Err(format!("Unexpected temporary entry: {}", temporary.display()).into());
        }
        verify_owner(&temporary)?;
        fs::remove_file(&temporary)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    drop(file);
    if let Err(error) = protect_existing_file(&temporary) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if path.try_exists()? {
        let meta = fs::symlink_metadata(path)?;
        if is_reparse(&meta) || !meta.is_file() {
            let _ = fs::remove_file(&temporary);
            return Err(format!("Expected a regular file at {}", path.display()).into());
        }
        verify_owner(path)?;
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    verify_existing_file(path, true)
}

fn entries(path: &Path) -> Result<Vec<(String, fs::Metadata)>> {
    let mut result = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if is_reparse(&meta) {
            return Err(format!(
                "Reparse point not allowed in managed folder: {}",
                entry.path().display()
            )
            .into());
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("Non-Unicode entry in {}", path.display()))?;
        result.push((name, meta));
    }
    Ok(result)
}

pub fn prepare_app_dir(app_dir: &Path, root_exe: &Path) -> Result<()> {
    verify_existing_dir(app_dir)?;
    ensure_ancestors_safe(app_dir)?;
    for (name, meta) in entries(app_dir)? {
        if !is_allowed_app_entry(&name) {
            return Err(format!(
                "The application folder contains an unexpected entry: {name}. Install RAMDisk into a clean protected folder.",
            )
            .into());
        }
        if name.eq_ignore_ascii_case("runtime") {
            if !meta.is_dir() || is_reparse(&meta) {
                return Err("The runtime path must be a regular directory".into());
            }
        } else if !meta.is_file() {
            return Err(format!("Unexpected directory in application folder: {name}").into());
        }
    }
    set_protected_dacl(app_dir, true)?;
    verify_security(app_dir, AclPolicy::Strict { require_protected: true })?;
    if !root_exe
        .parent()
        .is_some_and(|parent| same_path(parent, app_dir))
        || !root_exe.is_file()
    {
        return Err(format!("Controller executable is missing: {}", root_exe.display()).into());
    }
    protect_existing_file(root_exe)?;
    Ok(())
}

pub fn validate_runtime_dir(app_dir: &Path) -> Result<()> {
    let dir = runtime_dir_for(app_dir);
    if !dir.try_exists()? {
        return Ok(());
    }
    verify_existing_dir(&dir)?;
    set_protected_dacl(&dir, true)?;
    verify_security(&dir, AclPolicy::Strict { require_protected: true })?;
    let mut manifest_seen = false;
    let mut entry_count = 0;
    for (name, meta) in entries(&dir)? {
        entry_count += 1;
        if !is_allowed_runtime_entry(&name) {
            return Err(format!(
                "The runtime folder contains a file not managed by RAMDisk: {name}. Remove it manually before repairing."
            )
            .into());
        }
        if !meta.is_file() {
            return Err(format!("Unexpected directory in runtime folder: {name}").into());
        }
        let path = dir.join(&name);
        protect_existing_file(&path)?;
        if name.eq_ignore_ascii_case("manifest.json") {
            manifest_seen = true;
            validate_manifest(app_dir, &path)?;
        }
    }
    if entry_count > 0 && !manifest_seen {
        return Err("The runtime folder is not managed by RAMDisk (manifest.json is missing). Remove it manually before repairing.".into());
    }
    Ok(())
}

fn normalize_path(path: &Path) -> String {
    strip_verbatim(path)
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase()
}

fn same_path(a: &Path, b: &Path) -> bool {
    normalize_path(a) == normalize_path(b)
}

fn validate_manifest(app_dir: &Path, path: &Path) -> Result<Manifest> {
    let text = fs::read_to_string(path)?;
    let manifest: Manifest = serde_json::from_str(&text)
        .map_err(|error| format!("Invalid runtime manifest {}: {error}", path.display()))?;
    if manifest.schema != 1 {
        return Err(format!("Unsupported runtime manifest schema: {}", manifest.schema).into());
    }
    if normalize_path(Path::new(&manifest.app_dir)) != normalize_path(app_dir) {
        return Err("Runtime manifest belongs to a different application folder".into());
    }
    if manifest.backend_sha256 != dependencies::MEMFS_SHA256 {
        return Err("Runtime manifest names an unsupported MemFs backend".into());
    }
    if manifest.version.is_empty() {
        return Err("Runtime manifest has no RAMDisk version".into());
    }
    Ok(manifest)
}

pub fn ensure_runtime_dir(app_dir: &Path) -> Result<PathBuf> {
    let dir = runtime_dir_for(app_dir);
    if !dir.try_exists()? {
        create_protected_dir(&dir)?;
    } else {
        validate_runtime_dir(app_dir)?;
    }
    Ok(dir)
}

pub fn write_runtime_manifest(app_dir: &Path) -> Result<()> {
    let dir = runtime_dir_for(app_dir);
    let manifest = Manifest {
        schema: 1,
        app_dir: normalize_path(app_dir),
        version: env!("CARGO_PKG_VERSION").to_string(),
        backend_sha256: dependencies::MEMFS_SHA256.to_string(),
    };
    let mut json = serde_json::to_string_pretty(&manifest)?;
    json.push('\n');
    write_protected_file(&dir.join("manifest.json"), json.as_bytes())
}

pub fn write_runtime_exe(app_dir: &Path, bytes: &[u8]) -> Result<()> {
    let dir = runtime_dir_for(app_dir);
    write_protected_file(&dir.join("ramdisk.exe"), bytes)
}

pub fn write_runtime_backend(app_dir: &Path, bytes: &[u8]) -> Result<()> {
    let dir = runtime_dir_for(app_dir);
    write_protected_file(&dir.join("memefs-x64.exe"), bytes)
}

pub fn write_runtime_winfsp_dll(app_dir: &Path, bytes: &[u8]) -> Result<()> {
    let dir = runtime_dir_for(app_dir);
    write_protected_file(&dir.join("winfsp-x64.dll"), bytes)
}

pub fn runtime_present() -> bool {
    runtime_dir().map(|dir| dir.is_dir()).unwrap_or(false)
}

pub fn runtime_ready() -> bool {
    let Ok(app_dir) = app_dir() else {
        return false;
    };
    let dir = runtime_dir_for(&app_dir);
    let Ok(meta) = fs::symlink_metadata(&dir) else {
        return false;
    };
    if is_reparse(&meta) || !meta.is_dir() {
        return false;
    }
    let Ok(_) = verify_security(&dir, AclPolicy::Strict { require_protected: true }) else {
        return false;
    };
    let Ok(manifest) = validate_manifest(&app_dir, &dir.join("manifest.json")) else {
        return false;
    };
    if manifest.version != env!("CARGO_PKG_VERSION") {
        return false;
    }
    let exe = dir.join("ramdisk.exe");
    let backend = dir.join("memefs-x64.exe");
    let winfsp = dir.join("winfsp-x64.dll");
    if verify_existing_file(&exe, true).is_err()
        || verify_existing_file(&backend, true).is_err()
        || verify_existing_file(&winfsp, true).is_err()
    {
        return false;
    }
    dependencies::memfs_status(&backend).is_ok() && dependencies::winfsp_dll_status(&winfsp).is_ok()
}

pub fn verify_controller_for_elevation() -> Result<PathBuf> {
    let exe = current_exe_path()?;
    let app_dir = app_dir_for_exe(&exe)?;
    let root_exe = controller_exe_for(&app_dir);
    let controller = if same_path(&exe, &root_exe) {
        exe.clone()
    } else {
        root_exe
    };
    verify_existing_dir(&app_dir)?;
    ensure_ancestors_safe(&app_dir)?;
    verify_security(&app_dir, AclPolicy::Strict { require_protected: false })?;
    verify_existing_file(&controller, false)?;
    if !controller.is_absolute() {
        return Err("Controller path is not absolute".into());
    }
    Ok(controller)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_app_and_runtime_directories() {
        assert_eq!(
            app_root_from_path(Path::new(r"C:\Program Files\RAMDisk\ramdisk.exe"), false).unwrap(),
            PathBuf::from(r"C:\Program Files\RAMDisk")
        );
        assert_eq!(
            app_root_from_path(Path::new(r"C:\Program Files\RAMDisk\runtime\ramdisk.exe"), true)
                .unwrap(),
            PathBuf::from(r"C:\Program Files\RAMDisk")
        );
        assert_eq!(
            app_root_from_path(Path::new(r"C:\Apps\runtime\ramdisk.exe"), false).unwrap(),
            PathBuf::from(r"C:\Apps\runtime")
        );
        assert!(app_root_from_path(Path::new(r"C:\ramdisk.exe"), false).is_err());
    }

    #[test]
    fn only_expected_managed_names_are_allowed() {
        assert!(is_allowed_runtime_entry("memefs-x64.exe"));
        assert!(is_allowed_runtime_entry("winfsp-x64.dll"));
        assert!(is_allowed_runtime_entry("update-task.xml"));
        assert!(is_allowed_runtime_entry("MANIFEST.JSON"));
        assert!(!is_allowed_runtime_entry("foreign.txt"));
        assert!(is_allowed_app_entry("unins000.exe"));
        assert!(is_allowed_app_entry("ramdisk.ico"));
        assert!(is_allowed_app_entry("runtime"));
        assert!(!is_allowed_app_entry("notes.txt"));
    }

    #[test]
    fn only_infrastructure_sids_are_admin() {
        assert!(is_admin_sid("S-1-5-18"));
        assert!(is_admin_sid("S-1-5-32-544"));
        assert!(!is_admin_sid("S-1-5-21-1"));
        assert!(!is_admin_sid("S-1-5-32-545"));
        assert_ne!(WRITE_MASK, 0);
        assert!(ANCESTOR_DANGER_MASK & FILE_DELETE_CHILD != 0);
    }

    #[test]
    fn normalizes_equivalent_paths() {
        assert!(same_path(
            Path::new(r"\\?\C:\Program Files\RAMDisk\"),
            Path::new(r"c:\program files\ramdisk")
        ));
        assert!(!same_path(
            Path::new(r"C:\Program Files\RAMDisk"),
            Path::new(r"C:\Program Files\RAMDisk2")
        ));
    }
}

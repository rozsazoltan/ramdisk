use crate::windows::Result;
use ramdisk::version::decode_fixed_version;
use std::{
    ffi::{c_void, OsStr},
    fs,
    io::Read,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    ptr,
};

pub(crate) const MEMFS_SHA256: &str =
    "2d5648993457ae981480ec990c6ab89f55ea8c89c20bc64a3c1bda2450b893da";
pub(crate) const WINFSP_DLL_SHA256: &str =
    "91d033a687cfa43504c2a8d399e241929f754856668842ded8815fad2e3b00d7";
const MEMFS_MAX_SIZE: u64 = 64 * 1024 * 1024;
const WINFSP_DLL_MAX_SIZE: u64 = 32 * 1024 * 1024;
const WINFSP_VERSION: (u16, u16, u16, u16) = (2, 2, 26323, 0);

pub fn manage_winfsp(path: Option<String>) -> std::result::Result<String, String> {
    run_winfsp_msi(path).map_err(|error| error.to_string())
}

fn require_drive_absent(root: &Path) -> Result<()> {
    if root.try_exists()? {
        return Err(format!("Stop RAMDisk before changing WinFsp. {} is still present.", root.display()).into());
    }
    Ok(())
}

#[test]
fn dependency_changes_require_an_absent_drive_even_without_a_heartbeat() {
    let root = std::env::temp_dir();
    assert!(require_drive_absent(&root).is_err());
    assert!(require_drive_absent(&root.join(format!("ramdisk-absent-{}", std::process::id()))).is_ok());
}

fn run_winfsp_msi(path: Option<String>) -> Result<String> {
    use crate::windows as win;
    const MSI_HASH: &str = "36ce01f9eedbbe6842b7fb4bedc79d7d4f71983e8aceb6877b46a07b331c7e19";
    let mut command = win::system_tool("msiexec.exe")?;
    let mut package;
    if let Some(path) = path {
        let path = PathBuf::from(path);
        if !path.is_absolute() || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("msi")) {
            return Err("Select an MSI file using an absolute path.".into());
        }
        // Deny writes and deletion while Windows Installer reads the verified MSI.
        package = fs::File::options().read(true).share_mode(1).open(&path)?;
        let mut bytes = Vec::new();
        (&mut package).take(32 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if sha256(&bytes)? != MSI_HASH {
            return Err("Expected the official winfsp-2.2.26323.msi (SHA-256 mismatch).".into());
        }
        command.arg("/i").arg(path).arg("ADDLOCAL=F.Main,F.User");
    } else {
        winfsp_status()?;
        if crate::tasks::tasks_exist()? {
            return Err("Remove RAMDisk tasks before removing WinFsp.".into());
        }
        command.args(["/x", "{6C5B526B-1884-4388-B46B-5349A211BDD4}"]);
    }
    // The disk may have started while the picker was open or the MSI was verified.
    require_drive_absent(Path::new(&crate::settings::load()?.root()))?;
    match command.arg("/norestart").status()?.code() {
        Some(0) => Ok("Windows Installer completed.".into()),
        Some(1602) => Ok("Windows Installer cancelled.".into()),
        Some(3010) => Ok("Restart Windows to finish the WinFsp change.".into()),
        Some(code) => Err(format!("Windows Installer failed (exit code {code}).").into()),
        None => Err("Windows Installer stopped unexpectedly.".into()),
    }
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
#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        key: *mut c_void,
        sub: *const u16,
        options: u32,
        access: u32,
        result: *mut *mut c_void,
    ) -> i32;
    fn RegQueryValueExW(
        key: *mut c_void,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: *mut c_void) -> i32;
}
#[link(name = "version")]
extern "system" {
    fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(file: *const u16, handle: u32, size: u32, data: *mut c_void) -> i32;
    fn VerQueryValueW(
        data: *const c_void,
        sub: *const u16,
        value: *mut *mut c_void,
        len: *mut u32,
    ) -> i32;
}
#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        alg: *mut *mut c_void,
        name: *const u16,
        implementation: *const u16,
        flags: u32,
    ) -> i32;
    fn BCryptGetProperty(
        obj: *mut c_void,
        name: *const u16,
        output: *mut u8,
        size: u32,
        result: *mut u32,
        flags: u32,
    ) -> i32;
    fn BCryptCreateHash(
        alg: *mut c_void,
        hash: *mut *mut c_void,
        object: *mut u8,
        object_len: u32,
        secret: *mut u8,
        secret_len: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: *mut c_void, input: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: *mut c_void, output: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: *mut c_void) -> i32;
    fn BCryptCloseAlgorithmProvider(alg: *mut c_void, flags: u32) -> i32;
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
#[repr(C)]
struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

fn program_files() -> Result<PathBuf> {
    let mut raw = ptr::null_mut();
    let id = Guid {
        d1: 0x905e63b6,
        d2: 0xc1bf,
        d3: 0x494e,
        d4: [0xb2, 0x9c, 0x65, 0xb7, 0x32, 0xd3, 0xd2, 0x1a],
    };
    let hr = unsafe { SHGetKnownFolderPath(&id, 0, ptr::null_mut(), &mut raw) };
    if hr < 0 {
        return Err(format!("Program Files lookup failed: HRESULT {hr:#x}").into());
    }
    if raw.is_null() {
        return Err("Program Files lookup returned a null path".into());
    }
    let base = unsafe {
        std::ffi::OsString::from_wide(std::slice::from_raw_parts(
            raw,
            (0..).take_while(|&i| *raw.add(i) != 0).count(),
        ))
    };
    unsafe {
        CoTaskMemFree(raw.cast());
    }
    Ok(PathBuf::from(base))
}

pub fn default_backend() -> Result<PathBuf> {
    let managed = crate::runtime::installed_backend_candidate();
    if !managed.as_os_str().is_empty() && managed.is_file() {
        return Ok(managed);
    }
    Ok(backend_in(&program_files()?))
}

fn backend_in(program_files: &Path) -> PathBuf {
    program_files.join("memefs").join("memefs-x64.exe")
}

fn winfsp_dir() -> Result<PathBuf> {
    let sub: Vec<u16> = OsStr::new(r"SOFTWARE\WinFsp")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut key = ptr::null_mut();
    let hklm = 0x80000002_u32 as i32 as isize as *mut c_void;
    let status = unsafe { RegOpenKeyExW(hklm, sub.as_ptr(), 0, 0x0001 | 0x0200, &mut key) };
    if status != 0 {
        return Err(format!("WinFsp registry key unavailable ({status})").into());
    }
    let name: Vec<u16> = OsStr::new("InstallDir")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut kind = 0u32;
    let mut len = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            ptr::null_mut(),
            &mut len,
        )
    };
    if len == 0 || len > 32768 || len % 2 != 0 {
        unsafe {
            RegCloseKey(key);
        }
        return Err("WinFsp InstallDir has invalid length".into());
    }
    let mut bytes = vec![0u8; len as usize];
    let status = if status == 0 {
        unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                ptr::null_mut(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut len,
            )
        }
    } else {
        status
    };
    unsafe {
        RegCloseKey(key);
    }
    if status != 0 || kind != 1 || len < 2 {
        return Err(format!("WinFsp InstallDir unavailable or invalid ({status})").into());
    }
    let wide: Vec<u16> = bytes[..len as usize]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|&c| c != 0)
        .collect();
    let dir = PathBuf::from(std::ffi::OsString::from_wide(&wide));
    if !dir.is_absolute() {
        return Err("WinFsp InstallDir is not absolute".into());
    }
    Ok(dir)
}

fn version(path: &Path) -> Result<(u16, u16, u16, u16)> {
    let file = wide(path.as_os_str());
    let size = unsafe { GetFileVersionInfoSizeW(file.as_ptr(), ptr::null_mut()) };
    if size == 0 {
        return Err(format!("{}: version resource unavailable", path.display()).into());
    }
    let mut data = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(file.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return Err(format!("{}: version resource read failed", path.display()).into());
    }
    let root: Vec<u16> = OsStr::new("\\").encode_wide().chain(Some(0)).collect();
    let mut value = ptr::null_mut();
    let mut len = 0;
    if unsafe { VerQueryValueW(data.as_ptr().cast(), root.as_ptr(), &mut value, &mut len) } == 0
        || value.is_null()
    {
        return Err(format!("{}: fixed version unavailable", path.display()).into());
    }
    let bytes = unsafe { std::slice::from_raw_parts(value.cast::<u8>(), len as usize) };
    decode_fixed_version(bytes).map_err(|e| format!("{}: {e}", path.display()).into())
}

pub(crate) fn sha256(bytes: &[u8]) -> Result<String> {
    let mut alg = ptr::null_mut();
    let mut hash = ptr::null_mut();
    let sha: Vec<u16> = OsStr::new("SHA256").encode_wide().chain(Some(0)).collect();
    let prop: Vec<u16> = OsStr::new("ObjectLength")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let status = unsafe { BCryptOpenAlgorithmProvider(&mut alg, sha.as_ptr(), ptr::null(), 0) };
    if status < 0 {
        return Err(format!("BCryptOpenAlgorithmProvider failed: {status:#x}").into());
    }
    let mut object_len = 0u32;
    let mut got = 0u32;
    let status = unsafe {
        BCryptGetProperty(
            alg,
            prop.as_ptr(),
            (&mut object_len as *mut u32).cast(),
            4,
            &mut got,
            0,
        )
    };
    if status < 0 {
        unsafe {
            BCryptCloseAlgorithmProvider(alg, 0);
        }
        return Err(format!("BCryptGetProperty failed: {status:#x}").into());
    }
    let mut object = vec![0u8; object_len as usize];
    let mut digest = [0u8; 32];
    let status = unsafe {
        BCryptCreateHash(
            alg,
            &mut hash,
            object.as_mut_ptr(),
            object.len() as u32,
            ptr::null_mut(),
            0,
            0,
        )
    };
    if status < 0 {
        unsafe {
            BCryptCloseAlgorithmProvider(alg, 0);
        }
        return Err(format!("BCryptCreateHash failed: {status:#x}").into());
    }
    let mut status = 0;
    for chunk in bytes.chunks(1 << 20) {
        status = unsafe { BCryptHashData(hash, chunk.as_ptr() as *mut u8, chunk.len() as u32, 0) };
        if status < 0 {
            break;
        }
    }
    if status >= 0 {
        status = unsafe { BCryptFinishHash(hash, digest.as_mut_ptr(), 32, 0) };
    }
    unsafe {
        BCryptDestroyHash(hash);
        BCryptCloseAlgorithmProvider(alg, 0);
    }
    if status < 0 {
        return Err(format!("BCrypt hashing failed: {status:#x}").into());
    }
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn report(name: &str, result: Result<()>) -> bool {
    match result {
        Ok(()) => {
            println!("{name}: OK");
            true
        }
        Err(e) => {
            println!("{name}: MISMATCH or missing ({e})");
            false
        }
    }
}

fn read_verified(
    path: &Path,
    expected: &str,
    max_size: u64,
    kind: &str,
) -> std::result::Result<Vec<u8>, String> {
    let name = || path.display().to_string();
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // deny writes/deletes while the verified bytes are copied
        .open(path)
        .map_err(|error| format!("{}: {error}", name()))?;
    let size = file
        .metadata()
        .map_err(|error| format!("{}: {error}", name()))?
        .len();
    if size > max_size {
        return Err(format!(
            "{}: file is too large for {kind} (maximum {} MiB)",
            name(),
            max_size / (1024 * 1024)
        ));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    let mut handle = file;
    (&mut handle)
        .take(max_size + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", name()))?;
    if bytes.len() as u64 > max_size {
        return Err(format!(
            "{}: file is too large for {kind} (maximum {} MiB)",
            name(),
            max_size / (1024 * 1024)
        ));
    }
    let actual = sha256(&bytes).map_err(|error| error.to_string())?;
    if actual != expected {
        return Err(format!("SHA-256 {actual}; expected {expected}"));
    }
    Ok(bytes)
}

pub(crate) fn read_memfs_verified(path: &Path) -> std::result::Result<Vec<u8>, String> {
    read_verified(path, MEMFS_SHA256, MEMFS_MAX_SIZE, "MemFs Extended")
}

pub(crate) fn read_winfsp_dll_verified() -> std::result::Result<Vec<u8>, String> {
    let dir = winfsp_dir().map_err(|error| error.to_string())?;
    read_verified(
        &dir.join("bin").join("winfsp-x64.dll"),
        WINFSP_DLL_SHA256,
        WINFSP_DLL_MAX_SIZE,
        "WinFsp",
    )
}

pub(crate) fn winfsp_dll_status(path: &Path) -> std::result::Result<(), String> {
    read_verified(path, WINFSP_DLL_SHA256, WINFSP_DLL_MAX_SIZE, "WinFsp").map(|_| ())
}

pub fn memfs_status(path: &Path) -> std::result::Result<(), String> {
    read_memfs_verified(path).map(|_| ())
}

pub fn winfsp_status() -> std::result::Result<(), String> {
    let dir = winfsp_dir().map_err(|error| error.to_string())?;
    for file in ["winfsp-x64.dll", "winfsp-x64.sys"] {
        let path = dir.join("bin").join(file);
        match version(&path) {
            Ok(version) if version == WINFSP_VERSION => {}
            Ok(version) => {
                return Err(format!(
                    "{file}: found {version:?}, expected {WINFSP_VERSION:?}"
                ))
            }
            Err(error) => return Err(format!("{file}: {error}")),
        }
    }
    Ok(())
}

pub fn check(path: Option<&Path>) -> Result<()> {
    let backend = path
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(default_backend);
    let backend_ok = report(
        "MemFs Extended v3.5",
        backend.and_then(|p| read_memfs_verified(&p).map(|_| ()).map_err(Into::into)),
    );
    let host_ok = report(
        "WinFsp x64 2.2.26323.0",
        winfsp_dir().and_then(|dir| {
            let mut ok = true;
            for file in ["winfsp-x64.dll", "winfsp-x64.sys"] {
                let p = dir.join("bin").join(file);
                match version(&p) {
                    Ok(v) if v == WINFSP_VERSION => println!("  {file}: {v:?} OK"),
                    Ok(v) => {
                        println!("  {file}: {v:?}; expected {WINFSP_VERSION:?}");
                        ok = false;
                    }
                    Err(e) => {
                        println!("  {file}: missing/mismatch ({e})");
                        ok = false;
                    }
                }
            }
            if ok {
                Ok(())
            } else {
                Err("one or more WinFsp files failed validation".into())
            }
        }),
    );
    if backend_ok && host_ok {
        Ok(())
    } else {
        Err("dependency check failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_default_lives_under_program_files() {
        assert_eq!(
            backend_in(Path::new(r"C:\Program Files")),
            PathBuf::from(r"C:\Program Files\memefs\memefs-x64.exe")
        );
    }

    #[test]
    fn cng_sha256_matches_known_vector() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn memfs_verification_rejects_wrong_hash() {
        let path = std::env::temp_dir().join(format!(
            "ramdisk-memfs-test-{}-{}.exe",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, b"not memfs").unwrap();
        let result = read_memfs_verified(&path);
        let _ = fs::remove_file(&path);
        let error = result.unwrap_err();
        assert!(error.starts_with("SHA-256 "));
        assert!(error.contains("; expected "));
    }
}

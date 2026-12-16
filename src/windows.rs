use std::{ffi::OsStr, fs, io, mem, os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt}, path::{Path, PathBuf}, process::{Child, Command, Output}, ptr};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const CREATE_NO_WINDOW: u32 = 0x08000000;
type Handle = *mut std::ffi::c_void;

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[repr(C)]
struct BasicLimits {
    per_process_time: i64, per_job_time: i64, flags: u32,
    min_working_set: usize, max_working_set: usize, active_process_limit: u32,
    affinity: usize, priority_class: u32, scheduling_class: u32,
}
#[repr(C)]
struct IoCounters { read_operations: u64, write_operations: u64, other_operations: u64, read_bytes: u64, write_bytes: u64, other_bytes: u64 }
#[repr(C)]
struct ExtendedLimits { basic: BasicLimits, io: IoCounters, process_memory_limit: usize, job_memory_limit: usize, peak_process_memory: usize, peak_job_memory: usize }

#[repr(C)]
struct MemoryStatusEx {
    length: u32,
    memory_load: u32,
    total_physical: u64,
    available_physical: u64,
    total_page_file: u64,
    available_page_file: u64,
    total_virtual: u64,
    available_virtual: u64,
    available_extended: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    pub free: u64,
}

impl DiskSpace {
    pub fn used(self) -> u64 {
        self.total.saturating_sub(self.free)
    }
    pub fn used_percent(self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.used() as f64 * 100.0 / self.total as f64
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryStatus {
    pub load_percent: u32,
    pub total_physical: u64,
    pub available_physical: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
    fn GetLocalTime(time: *mut SystemTime);
    fn GetDiskFreeSpaceExW(
        directory: *const u16,
        free_available: *mut u64,
        total: *mut u64,
        total_free: *mut u64,
    ) -> i32;
    fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
    fn AttachConsole(pid: u32) -> i32;
    fn FreeConsole() -> i32;
    fn GetStdHandle(kind: u32) -> Handle;
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn ExpandEnvironmentStringsW(source: *const u16, target: *mut u16, size: u32) -> u32;
    fn CreateJobObjectW(attributes: *const std::ffi::c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: i32, info: *const std::ffi::c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(process: Handle, exit_code: *mut u32) -> i32;
}
#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        key: *mut std::ffi::c_void,
        subkey: *const u16,
        options: u32,
        access: u32,
        result: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn RegQueryValueExW(
        key: *mut std::ffi::c_void,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: *mut std::ffi::c_void) -> i32;
}
#[link(name = "user32")]
extern "system" {
    fn SendMessageTimeoutW(hwnd: Handle, msg: u32, wp: usize, lp: isize, flags: u32, timeout: u32, result: *mut usize) -> isize;
    fn MessageBoxW(hwnd: Handle, text: *const u16, caption: *const u16, style: u32) -> i32;
}
#[repr(C)]
struct ShellExecuteInfoW {
    cb_size: u32,
    f_mask: u32,
    hwnd: Handle,
    lp_verb: *const u16,
    lp_file: *const u16,
    lp_parameters: *const u16,
    lp_directory: *const u16,
    n_show: i32,
    h_inst_app: Handle,
    lp_id_list: *mut std::ffi::c_void,
    lp_class: *const u16,
    hkey_class: *mut std::ffi::c_void,
    dw_hot_key: u32,
    h_icon_or_monitor: Handle,
    h_process: Handle,
}
#[repr(C)]
struct BrowseInfoW {
    hwnd_owner: Handle,
    pidl_root: *const std::ffi::c_void,
    display_name: *mut u16,
    title: *const u16,
    flags: u32,
    callback: Option<unsafe extern "system" fn(Handle, u32, isize, isize) -> i32>,
    l_param: isize,
    image: i32,
}
#[link(name = "shell32")]
extern "system" {
    fn IsUserAnAdmin() -> i32;
    fn ShellExecuteExW(info: *mut ShellExecuteInfoW) -> i32;
    fn ShellExecuteW(hwnd: Handle, op: *const u16, file: *const u16, params: *const u16, directory: *const u16, show: i32) -> Handle;
    fn SHBrowseForFolderW(info: *mut BrowseInfoW) -> *mut std::ffi::c_void;
    fn SHGetPathFromIDListW(pidl: *const std::ffi::c_void, path: *mut u16) -> i32;
}
#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(memory: *mut std::ffi::c_void);
}
fn wide(s: &str) -> Vec<u16> { OsStr::new(s).encode_wide().chain(Some(0)).collect() }
pub fn is_admin() -> bool { unsafe { IsUserAnAdmin() != 0 } }
pub fn detach_console() { unsafe { FreeConsole(); } }
pub fn attach_console() {
    // Preserve inherited pipes when a shell captures CLI output.
    unsafe {
        if GetStdHandle(-11i32 as u32).is_null() {
            AttachConsole(u32::MAX);
        }
    }
}

pub fn pick_backend() -> Result<Option<String>> {
    pick_file("Select MemFs Extended", "MemFs Extended (memefs-x64.exe)\0*.exe\0")
}

pub fn pick_file(title: &str, filter: &str) -> Result<Option<String>> {
    use windows_sys::Win32::UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::GetActiveWindow};
    let mut path = vec![0u16; 32768];
    let title = wide(title);
    let filter = wide(filter);
    let mut dialog = OPENFILENAMEW {
        lStructSize: mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetActiveWindow() },
        lpstrTitle: title.as_ptr(),
        lpstrFilter: filter.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return match unsafe { CommDlgExtendedError() } {
            0 => Ok(None),
            code => Err(format!("File picker failed ({code:#x})").into()),
        };
    }
    let len = path.iter().position(|&c| c == 0).ok_or("Invalid file path")?;
    Ok(Some(String::from_utf16(&path[..len])?))
}
pub fn pick_folder(title: &str) -> Result<Option<String>> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    let mut display = [0u16; 260];
    let title = wide(title);
    let mut info = BrowseInfoW {
        hwnd_owner: unsafe { GetActiveWindow() },
        pidl_root: ptr::null(),
        display_name: display.as_mut_ptr(),
        title: title.as_ptr(),
        flags: 0x0001 | 0x0010 | 0x0040, // RETURNONLYFSDIRS | EDITBOX | NEWDIALOGSTYLE
        callback: None,
        l_param: 0,
        image: 0,
    };
    let pidl = unsafe { SHBrowseForFolderW(&mut info) };
    if pidl.is_null() {
        return Ok(None);
    }
    let mut path = [0u16; 32768];
    let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) };
    unsafe { CoTaskMemFree(pidl); }
    if ok == 0 {
        return Err("Could not read the selected folder path".into());
    }
    let len = path.iter().position(|&c| c == 0).ok_or("Invalid folder path")?;
    Ok(Some(String::from_utf16(&path[..len])?))
}
pub fn confirm_stop() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_YESNO};
    let text = wide("Stopping destroys all RAM disk contents. Close applications using the drive first. Stop RAMDisk?");
    let title = wide("Stop RAMDisk");
    unsafe { MessageBoxW(ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND) == IDYES }
}

pub fn message_box(title: &str, message: &str) {
    let msg = wide(message);
    let caption = wide(title);
    unsafe { MessageBoxW(ptr::null_mut(), msg.as_ptr(), caption.as_ptr(), 0x10 | 0x10000); }
}
fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for c in argument.chars() {
        if c == '\\' {
            backslashes += 1;
        } else if c == '"' {
            quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
            quoted.push('"');
            backslashes = 0;
        } else {
            quoted.push_str(&"\\".repeat(backslashes));
            backslashes = 0;
            quoted.push(c);
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}
// Runs the installed controller elevated with UAC and waits for it to finish.
pub fn run_elevated(args: &[&str]) -> Result<()> {
    let exe = crate::runtime::verify_controller_for_elevation()?;
    let expected_sid = user_sid()?;
    if expected_sid == "S-1-5-18" {
        return Err("Run this command as the interactive user, not SYSTEM".into());
    }
    let file = wide(&exe.to_string_lossy());
    let parameters = args.iter().map(|arg| quote_argument(arg)).collect::<Vec<_>>().join(" ");
    let params = wide(&format!("--gui-helper {expected_sid} {parameters}"));
    let verb = wide("runas");
    let mut info: ShellExecuteInfoW = unsafe { mem::zeroed() };
    info.cb_size = mem::size_of::<ShellExecuteInfoW>() as u32;
    info.f_mask = 0x0000_0040; // SEE_MASK_NOCLOSEPROCESS
    info.lp_verb = verb.as_ptr();
    info.lp_file = file.as_ptr();
    info.lp_parameters = params.as_ptr();
    info.n_show = 0; // SW_HIDE
    let started = unsafe { ShellExecuteExW(&mut info) };
    if started == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(1223) {
            return Err("Elevation was cancelled".into());
        }
        return Err(format!("Could not start elevated RAMDisk helper: {error}").into());
    }
    if info.h_process.is_null() {
        return Err("Elevated helper returned no process handle".into());
    }
    unsafe { WaitForSingleObject(info.h_process, 0xffff_ffff); }
    let mut code = 0u32;
    let read = unsafe { GetExitCodeProcess(info.h_process, &mut code) };
    unsafe { CloseHandle(info.h_process); }
    if read == 0 {
        return Err(format!("Could not read elevated helper exit code: {}", io::Error::last_os_error()).into());
    }
    if code != 0 {
        return Err(format!("RAMDisk {} failed (exit code {code}). Check the Windows error dialog.", args[0]).into());
    }
    Ok(())
}
pub fn open_folder(path: &str) -> Result<()> {
    let verb = wide("open");
    let target = wide(path);
    let result = unsafe { ShellExecuteW(ptr::null_mut(), verb.as_ptr(), target.as_ptr(), ptr::null(), ptr::null(), 1) };
    if result as isize <= 32 {
        return Err(format!("Could not open {path}").into());
    }
    Ok(())
}
pub fn require_admin() -> Result<()> {
    if !is_admin() { return Err("Run from an elevated terminal".into()); }
    Ok(())
}
pub fn system_drive() -> Option<char> {
    let mut buffer = [0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() { return None; }
    String::from_utf16(&buffer[..len]).ok()?.chars().next().map(|c| c.to_ascii_uppercase())
}
pub fn windows_directory() -> Result<PathBuf> {
    let mut buffer = [0u16; 32768];
    let len = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error().into());
    }
    Ok(PathBuf::from(String::from_utf16(&buffer[..len])?))
}
pub fn system_tool(name: &str) -> Result<Command> {
    let mut buffer = [0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() { return Err(io::Error::last_os_error().into()); }
    let dir = PathBuf::from(String::from_utf16(&buffer[..len])?);
    let mut cmd = Command::new(dir.join(name));
    cmd.creation_flags(CREATE_NO_WINDOW);
    Ok(cmd)
}
pub fn checked(cmd: &mut Command) -> Result<Output> {
    let result = cmd.output()?;
    if !result.status.success() {
        return Err(format!("{:?}: {}: {} {}", cmd, result.status, String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr)).into());
    }
    Ok(result)
}
pub use ramdisk::sid::valid_sid;
pub fn user_sid() -> Result<String> {
    let output = checked(system_tool("whoami.exe")?.args(["/user", "/fo", "csv", "/nh"]))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let sid = text.split('"').find(|s| valid_sid(s)).ok_or("Could not read Windows user SID")?;
    Ok(sid.to_string())
}
pub fn uptime_ms() -> u64 { unsafe { GetTickCount64() } }
pub fn local_date_time() -> (u16, u16, u16, u8, u8) {
    let mut time: SystemTime = unsafe { mem::zeroed() };
    unsafe { GetLocalTime(&mut time); }
    (time.year, time.month, time.day, time.hour as u8, time.minute as u8)
}
pub fn file_replaceable(path: &Path) -> bool {
    match fs::OpenOptions::new()
        .access_mode(0x0001_0000) // DELETE
        .share_mode(0x0000_0007)
        .open(path)
    {
        Ok(_) => true,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}
pub fn disk_space(path: &str) -> Result<DiskSpace> {
    let name = wide(path);
    let mut free_available = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    if unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut free_available,
            &mut total,
            &mut total_free,
        )
    } == 0
    {
        return Err(format!("Could not read capacity for {path}: {}", io::Error::last_os_error()).into());
    }
    let free = if free_available > 0 { free_available } else { total_free };
    if total == 0 || free > total {
        return Err(format!("Invalid capacity reported for {path}").into());
    }
    Ok(DiskSpace { total, free })
}
pub fn memory_status() -> Result<MemoryStatus> {
    let mut status: MemoryStatusEx = unsafe { mem::zeroed() };
    status.length = mem::size_of::<MemoryStatusEx>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Err(format!("Could not read memory status: {}", io::Error::last_os_error()).into());
    }
    Ok(MemoryStatus {
        load_percent: status.memory_load,
        total_physical: status.total_physical,
        available_physical: status.available_physical,
    })
}

pub fn profile_dir_for_sid(sid: &str) -> Result<PathBuf> {
    if !valid_sid(sid) {
        return Err("Invalid user SID for profile lookup".into());
    }
    let subkey = wide(&format!(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"
    ));
    let mut key = ptr::null_mut();
    let hklm = 0x80000002_u32 as i32 as isize as *mut std::ffi::c_void;
    let status = unsafe { RegOpenKeyExW(hklm, subkey.as_ptr(), 0, 0x0001 | 0x0100, &mut key) };
    if status != 0 {
        return Err(format!("User profile registry key unavailable ({status})").into());
    }
    let name = wide("ProfileImagePath");
    let mut kind = 0u32;
    let mut len = 0u32;
    let status = unsafe {
        RegQueryValueExW(key, name.as_ptr(), ptr::null_mut(), &mut kind, ptr::null_mut(), &mut len)
    };
    if status != 0 || len == 0 || len > 32768 || len % 2 != 0 || (kind != 1 && kind != 2) {
        unsafe {
            RegCloseKey(key);
        }
        return Err("User profile path is unavailable or invalid".into());
    }
    let mut bytes = vec![0u8; len as usize];
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            bytes.as_mut_ptr(),
            &mut len,
        )
    };
    unsafe {
        RegCloseKey(key);
    }
    if status != 0 {
        return Err(format!("Could not read user profile path ({status})").into());
    }
    let units: Vec<u16> = bytes[..len as usize]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|&c| c != 0)
        .collect();
    if units.is_empty() {
        return Err("User profile path is empty".into());
    }
    let raw = String::from_utf16(&units)?;
    let expanded = if kind == 2 {
        let source = wide(&raw);
        let mut buffer = vec![0u16; 32768];
        let length = unsafe { ExpandEnvironmentStringsW(source.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
        if length == 0 || length as usize > buffer.len() {
            return Err("Could not expand user profile path".into());
        }
        let length = length as usize - 1;
        String::from_utf16(&buffer[..length])?
    } else {
        raw
    };
    Ok(PathBuf::from(expanded))
}

pub fn require_user() -> Result<()> {
    if user_sid()? == "S-1-5-18" { return Err("Run this command as the interactive user, not SYSTEM".into()); }
    Ok(())
}
pub fn verify_elevated_user(expected: &str) -> Result<()> {
    if !valid_sid(expected) || expected == "S-1-5-18" {
        return Err("Invalid elevated helper identity".into());
    }
    if user_sid()? != expected {
        return Err("Elevation uses a different Windows account. Start the action again from your own desktop session.".into());
    }
    Ok(())
}
pub fn broadcast_environment() {
    let setting = wide("Environment");
    let mut result = 0usize;
    unsafe { SendMessageTimeoutW(0xffffusize as Handle, 0x001a, 0, setting.as_ptr() as isize, 0x0002, 1000, &mut result); }
}
pub fn popup(message: String) {
    popup_with_title("RAMDisk - SSD fallback", message);
}
pub fn popup_with_title(title: &str, message: String) {
    let title = wide(title);
    std::thread::spawn(move || {
        let msg = wide(&message);
        unsafe { MessageBoxW(ptr::null_mut(), msg.as_ptr(), title.as_ptr(), 0x30 | 0x10000 | 0x40000); }
    });
}

// The kernel kills the backend when the supervising process loses its job handle.
pub struct Job(Handle);
impl Job {
    pub fn new() -> Result<Self> {
        let job = Self(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) });
        if job.0.is_null() { return Err(io::Error::last_os_error().into()); }
        let mut info: ExtendedLimits = unsafe { mem::zeroed() };
        info.basic.flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if unsafe { SetInformationJobObject(job.0, 9, (&info as *const ExtendedLimits).cast(), mem::size_of::<ExtendedLimits>() as u32) } == 0 { return Err(io::Error::last_os_error().into()); }
        Ok(job)
    }
    pub fn assign(&self, child: &Child) -> Result<()> {
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle().cast()) } == 0 { return Err(io::Error::last_os_error().into()); }
        Ok(())
    }
}
impl Drop for Job { fn drop(&mut self) { if !self.0.is_null() { unsafe { CloseHandle(self.0); } } } }
#[cfg(test)]
mod tests {
    use super::quote_argument;
    #[test]
    fn quotes_elevated_arguments_for_windows_command_line() {
        assert_eq!(quote_argument("start"), "start");
        assert_eq!(quote_argument(r"C:\my tools\cfg.json"), r#""C:\my tools\cfg.json""#);
        assert_eq!(quote_argument(r#"a \"quoted" value"#), r#""a \\\"quoted\" value""#);
    }
}

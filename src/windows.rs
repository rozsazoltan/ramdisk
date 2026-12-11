use std::{ffi::OsStr, io, mem, os::windows::{ffi::OsStrExt, io::AsRawHandle, process::CommandExt}, path::PathBuf, process::{Child, Command, Output}, ptr};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const ROOT: &str = "R:\\";
pub const TEMP: &str = r"R:\Temp";
pub const READY: &str = r"R:\.ramdisk-ready";
pub const CREATE_NO_WINDOW: u32 = 0x08000000;
type Handle = *mut std::ffi::c_void;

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

#[link(name = "kernel32")]
extern "system" {
    fn FreeConsole() -> i32;
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn CreateJobObjectW(attributes: *const std::ffi::c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: i32, info: *const std::ffi::c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
}
#[link(name = "user32")]
extern "system" {
    fn SendMessageTimeoutW(hwnd: Handle, msg: u32, wp: usize, lp: isize, flags: u32, timeout: u32, result: *mut usize) -> isize;
    fn MessageBoxW(hwnd: Handle, text: *const u16, caption: *const u16, style: u32) -> i32;
}
#[link(name = "shell32")]
extern "system" { fn IsUserAnAdmin() -> i32; }

fn wide(s: &str) -> Vec<u16> { OsStr::new(s).encode_wide().chain(Some(0)).collect() }
pub fn detach_console() { unsafe { FreeConsole(); } }
pub fn require_admin() -> Result<()> {
    if unsafe { IsUserAnAdmin() } == 0 { return Err("Run from an elevated terminal".into()); }
    Ok(())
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
pub fn valid_sid(sid: &str) -> bool {
    sid.starts_with("S-1-") && sid[4..].split('-').count() >= 2 && sid[4..].split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}
pub fn user_sid() -> Result<String> {
    let output = checked(system_tool("whoami.exe")?.args(["/user", "/fo", "csv", "/nh"]))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let sid = text.split('"').find(|s| valid_sid(s)).ok_or("Could not read Windows user SID")?;
    Ok(sid.to_string())
}
pub fn require_user() -> Result<()> {
    if user_sid()? == "S-1-5-18" { return Err("Run this command as the interactive user, not SYSTEM".into()); }
    Ok(())
}
pub fn broadcast_environment() {
    let setting = wide("Environment");
    let mut result = 0usize;
    unsafe { SendMessageTimeoutW(0xffffusize as Handle, 0x001a, 0, setting.as_ptr() as isize, 0x0002, 1000, &mut result); }
}
pub fn popup(message: String) {
    std::thread::spawn(move || {
        let msg = wide(&message);
        let title = wide("RAMDisk - SSD fallback");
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

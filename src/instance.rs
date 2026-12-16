use crate::windows::Result;
use std::{
    ffi::{c_void, OsStr},
    io,
    os::windows::ffi::OsStrExt,
    ptr, thread,
    time::Duration,
};

type Handle = *mut c_void;

const GUI_MUTEX: &str = "Local\\RAMDisk.GuiMutex";
const GUI_EVENT: &str = "Local\\RAMDisk.GuiActivate";
const GUI_STATE: &str = "Local\\RAMDisk.GuiState";
const ERROR_ALREADY_EXISTS: u32 = 183;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const FILE_MAP_READ: u32 = 0x0004;
const FILE_MAP_WRITE: u32 = 0x0002;
const PAGE_READWRITE: u32 = 0x04;
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const SW_RESTORE: i32 = 9;
const WAIT_OBJECT_0: u32 = 0;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attributes: *const c_void, initial_owner: i32, name: *const u16) -> Handle;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateEventW(attributes: *const c_void, manual_reset: i32, initial_state: i32, name: *const u16) -> Handle;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn CreateFileMappingW(
        file: Handle,
        attributes: *const c_void,
        protect: u32,
        maximum_high: u32,
        maximum_low: u32,
        name: *const u16,
    ) -> Handle;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn MapViewOfFile(
        mapping: Handle,
        access: u32,
        offset_high: u32,
        offset_low: u32,
        bytes: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(view: *const c_void) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn EnumWindows(callback: Option<unsafe extern "system" fn(Handle, isize) -> i32>, lparam: isize) -> i32;
    fn FindWindowW(class_name: *const u16, window_name: *const u16) -> Handle;
    fn GetWindowThreadProcessId(window: Handle, pid: *mut u32) -> u32;
    fn IsWindowVisible(window: Handle) -> i32;
    fn GetWindowTextLengthW(window: Handle) -> i32;
    fn GetWindowTextW(window: Handle, buffer: *mut u16, length: i32) -> i32;
    fn ShowWindow(window: Handle, command: i32) -> i32;
    fn BringWindowToTop(window: Handle) -> i32;
    fn SetForegroundWindow(window: Handle) -> i32;
    fn SwitchToThisWindow(window: Handle, alt_tab: i32);
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

pub struct GuiInstance {
    mutex: Handle,
    mapping: Handle,
    view: *mut c_void,
    event: Handle,
}

impl Drop for GuiInstance {
    fn drop(&mut self) {
        if !self.view.is_null() {
            unsafe {
                UnmapViewOfFile(self.view);
            }
        }
        if !self.mapping.is_null() {
            unsafe {
                CloseHandle(self.mapping);
            }
        }
        if !self.event.is_null() {
            unsafe {
                CloseHandle(self.event);
            }
        }
        if !self.mutex.is_null() {
            unsafe {
                CloseHandle(self.mutex);
            }
        }
    }
}

fn focus_window(window: Handle) -> bool {
    if window.is_null() {
        return false;
    }
    unsafe {
        ShowWindow(window, SW_RESTORE);
        BringWindowToTop(window);
        SetForegroundWindow(window);
        SwitchToThisWindow(window, 1);
    }
    true
}

struct WindowSearch {
    pid: u32,
    window: Handle,
}

unsafe extern "system" fn find_pid_window(window: Handle, lparam: isize) -> i32 {
    let search = &mut *(lparam as *mut WindowSearch);
    let mut pid = 0u32;
    GetWindowThreadProcessId(window, &mut pid);
    if pid != search.pid || IsWindowVisible(window) == 0 {
        return 1;
    }
    let length = GetWindowTextLengthW(window);
    if length <= 0 {
        return 1;
    }
    let mut buffer = vec![0u16; (length + 1).min(256) as usize];
    let copied = GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32);
    if copied > 0 {
        let title = String::from_utf16_lossy(&buffer[..copied as usize]);
        if title.eq_ignore_ascii_case("RAMDisk") {
            search.window = window;
            return 0;
        }
    }
    if search.window.is_null() {
        search.window = window;
    }
    1
}

fn focus_pid_window(pid: u32) -> bool {
    let mut search = WindowSearch {
        pid,
        window: ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(find_pid_window), (&mut search as *mut WindowSearch) as isize);
    }
    focus_window(search.window)
}

fn focus_title_window(title: &str) -> bool {
    let name = wide(title);
    let window = unsafe { FindWindowW(ptr::null(), name.as_ptr()) };
    focus_window(window)
}

fn read_existing_pid() -> Option<u32> {
    let name = wide(GUI_STATE);
    let mapping = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
    if mapping.is_null() {
        return None;
    }
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, std::mem::size_of::<u32>()) };
    let pid = if view.is_null() {
        None
    } else {
        Some(unsafe { (view as *const u32).read_unaligned() })
    };
    if !view.is_null() {
        unsafe {
            UnmapViewOfFile(view);
        }
    }
    unsafe {
        CloseHandle(mapping);
    }
    pid.filter(|pid| *pid != 0)
}

fn signal_pid(pid: u32) {
    unsafe {
        AllowSetForegroundWindow(pid);
    }
    let name = wide(GUI_EVENT);
    let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if !event.is_null() {
        unsafe {
            SetEvent(event);
            CloseHandle(event);
        }
    }
    focus_pid_window(pid);
}

pub fn focus_existing() -> bool {
    if let Some(pid) = read_existing_pid() {
        if focus_pid_window(pid) {
            signal_pid(pid);
            return true;
        }
        signal_pid(pid);
    }
    focus_title_window("RAMDisk")
}

fn focus_existing_with_retry() {
    for attempt in 0..=10 {
        if focus_existing() {
            return;
        }
        if attempt < 10 {
            thread::sleep(Duration::from_millis(50));
        }
    }
    // The holder may still be creating its window; fall back to a title search.
    focus_title_window("RAMDisk");
}

pub fn acquire() -> Result<Option<GuiInstance>> {
    let name = wide(GUI_MUTEX);
    let mutex = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
    if mutex.is_null() {
        return Err(format!("Could not create single-instance mutex: {}", io::Error::last_os_error()).into());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(mutex);
        }
        focus_existing_with_retry();
        return Ok(None);
    }

    let mapping_name = wide(GUI_STATE);
    let mapping = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            ptr::null(),
            PAGE_READWRITE,
            0,
            std::mem::size_of::<u32>() as u32,
            mapping_name.as_ptr(),
        )
    };
    if mapping.is_null() {
        unsafe {
            CloseHandle(mutex);
        }
        return Err(format!("Could not create GUI state mapping: {}", io::Error::last_os_error()).into());
    }
    let view = unsafe {
        MapViewOfFile(
            mapping,
            FILE_MAP_WRITE,
            0,
            0,
            std::mem::size_of::<u32>(),
        )
    };
    if view.is_null() {
        unsafe {
            CloseHandle(mapping);
            CloseHandle(mutex);
        }
        return Err(format!("Could not map GUI state: {}", io::Error::last_os_error()).into());
    }
    unsafe {
        (view as *mut u32).write_unaligned(std::process::id());
    }

    let event_name = wide(GUI_EVENT);
    let event = unsafe { CreateEventW(ptr::null(), 0, 0, event_name.as_ptr()) };
    if event.is_null() {
        unsafe {
            UnmapViewOfFile(view);
            CloseHandle(mapping);
            CloseHandle(mutex);
        }
        return Err(format!("Could not create GUI activation event: {}", io::Error::last_os_error()).into());
    }
    let event_handle = event as usize;
    let pid = std::process::id();
    let _ = thread::Builder::new()
        .name("gui-activate".into())
        .spawn(move || {
            let handle = event_handle as Handle;
            loop {
                let wait = unsafe { WaitForSingleObject(handle, u32::MAX) };
                if wait != WAIT_OBJECT_0 {
                    break;
                }
                focus_pid_window(pid);
            }
        });

    Ok(Some(GuiInstance {
        mutex,
        mapping,
        view,
        event,
    }))
}

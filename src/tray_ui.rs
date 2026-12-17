use crate::{tray, windows};
use std::{
    mem,
    os::windows::ffi::OsStrExt,
    ptr,
    sync::atomic::{AtomicPtr, AtomicU32, Ordering},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Shell::{
            Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NOTIFYICONDATAW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
            DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, LoadImageW,
            PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
            SetTimer, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, IMAGE_ICON,
            LR_LOADFROMFILE, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
            TPM_RETURNCMD, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WM_USER,
            WNDCLASSW, WS_OVERLAPPED,
        },
    },
};

const CALLBACK: u32 = WM_USER + 1;
const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_ENDSESSION: u32 = 0x0016;
const ID_START: usize = 1;
const ID_STOP: usize = 2;
const ID_OPEN: usize = 3;
const TIMER_TIP: usize = 1;
const TIP_REFRESH_MS: u32 = 2000;
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static TRAY_DATA: AtomicPtr<NOTIFYICONDATAW> = AtomicPtr::new(ptr::null_mut());

pub fn run() -> windows::Result<()> {
    unsafe {
        let mutex_name = wide("Local\\RAMDisk.Tray");
        let mutex = CreateMutexW(ptr::null(), 1, mutex_name.as_ptr());
        if mutex.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(mutex);
            return Ok(());
        }
        let instance = GetModuleHandleW(ptr::null());
        let class_name = wide("RAMDiskTrayWindow");
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class_name.as_ptr(),
            ..mem::zeroed()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if hwnd.is_null() {
            CloseHandle(mutex);
            return Err(std::io::Error::last_os_error().into());
        }
        let icon_path = crate::runtime::app_dir()?.join("ramdisk.ico");
        let path: Vec<u16> = icon_path.as_os_str().encode_wide().chain(Some(0)).collect();
        let icon = LoadImageW(
            ptr::null_mut(),
            path.as_ptr(),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE,
        );
        if icon.is_null() {
            DestroyWindow(hwnd);
            CloseHandle(mutex);
            return Err(std::io::Error::last_os_error().into());
        }
        let mut data: NOTIFYICONDATAW = mem::zeroed();
        data.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = CALLBACK;
        data.hIcon = icon;
        fill_tip(&mut data);
        if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
            DestroyWindow(hwnd);
            DestroyIcon(icon);
            CloseHandle(mutex);
            return Err(std::io::Error::last_os_error().into());
        }
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );
        TRAY_DATA.store(&mut data, Ordering::Relaxed);
        SetTimer(hwnd, TIMER_TIP, TIP_REFRESH_MS, None);
        let mut msg: MSG = mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        TRAY_DATA.store(ptr::null_mut(), Ordering::Relaxed);
        Shell_NotifyIconW(NIM_DELETE, &data);
        DestroyWindow(hwnd);
        DestroyIcon(icon);
        CloseHandle(mutex);
        Ok(())
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == TASKBAR_CREATED.load(Ordering::Relaxed) {
        let data = TRAY_DATA.load(Ordering::Relaxed);
        if !data.is_null() {
            fill_tip(&mut *data);
            Shell_NotifyIconW(NIM_ADD, &*data);
        }
        return 0;
    }
    match message {
        WM_TIMER if wparam == TIMER_TIP => {
            refresh_tip();
            0
        }
        CALLBACK if lparam as u32 == WM_LBUTTONUP => {
            tray::dispatch(tray::Action::Open);
            0
        }
        CALLBACK if lparam as u32 == WM_RBUTTONUP => show_menu(hwnd),
        WM_QUERYENDSESSION => {
            crate::watchdog::restore_on_session_end();
            1
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                crate::watchdog::restore_on_session_end();
                crate::watchdog::finish_session_end();
            } else {
                crate::watchdog::cancel_session_end();
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

unsafe fn show_menu(hwnd: HWND) -> LRESULT {
    let state = tray::state();
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return 0;
    }
    let (label, action) = if state.repair {
        ("Repair", tray::Action::Repair)
    } else {
        ("Start", tray::Action::Start)
    };
    let enabled = |action| {
        if state.allows(action) {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        }
    };
    AppendMenuW(
        menu,
        MF_STRING | MF_GRAYED,
        0,
        wide(&tray::tooltip()).as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(menu, enabled(action), ID_START, wide(label).as_ptr());
    AppendMenuW(
        menu,
        enabled(tray::Action::Stop),
        ID_STOP,
        wide("Stop").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(
        menu,
        enabled(tray::Action::Open),
        ID_OPEN,
        wide("Open Window").as_ptr(),
    );
    let mut point = mem::zeroed();
    GetCursorPos(&mut point);
    SetForegroundWindow(hwnd);
    let selected = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
        point.x,
        point.y,
        0,
        hwnd,
        ptr::null(),
    ) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    match selected {
        ID_START if state.repair => tray::dispatch(tray::Action::Repair),
        ID_START => tray::dispatch(tray::Action::Start),
        ID_STOP => tray::dispatch(tray::Action::Stop),
        ID_OPEN => tray::dispatch(tray::Action::Open),
        _ => {}
    }
    0
}

unsafe fn fill_tip(data: &mut NOTIFYICONDATAW) {
    let tip = wide(&tray::tooltip());
    data.szTip.fill(0);
    let len = tip.len().min(data.szTip.len());
    data.szTip[..len].copy_from_slice(&tip[..len]);
}

unsafe fn refresh_tip() {
    let data = TRAY_DATA.load(Ordering::Relaxed);
    if data.is_null() {
        return;
    }
    let data = &mut *data;
    fill_tip(data);
    Shell_NotifyIconW(NIM_MODIFY, data);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

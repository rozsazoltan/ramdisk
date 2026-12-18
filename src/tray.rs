use crate::{dependencies, gui, runtime, settings, tasks, windows as win};
use std::{
    path::Path,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Repair,
    Open,
}

#[derive(Default)]
pub struct State {
    pub running: bool,
    pub repair: bool,
    pub busy: bool,
    pub known: bool,
}

impl State {
    pub fn allows(&self, action: Action) -> bool {
        let enabled = self.known && !self.busy;
        match action {
            Action::Stop => enabled && self.running,
            Action::Start => enabled && !self.running && !self.repair,
            Action::Repair => enabled && !self.running && self.repair,
            Action::Open => true,
        }
    }
}

fn inspect(config: &ramdisk::config::Config) -> win::Result<State> {
    let running = Path::new(&config.root()).try_exists()?;
    Ok(State {
        known: true,
        running,
        repair: !running && (!tasks::both_tasks_exist()? || !tasks::runtime_ready()),
        busy: false,
    })
}

fn usage_text(used: Option<u64>, total: u64) -> String {
    match used {
        Some(used) => format!(
            "RAMDisk — Cache: {} / {}",
            crate::watchdog::format_bytes(used),
            crate::watchdog::format_bytes(total)
        ),
        None => format!(
            "RAMDisk — Cache: stopped / {}",
            crate::watchdog::format_bytes(total)
        ),
    }
}

pub fn tooltip() -> String {
    let Ok(config) = settings::load() else {
        return "RAMDisk".into();
    };
    let max = u64::from(config.ram_gib) * 1024 * 1024 * 1024;
    let running = Path::new(&config.root()).try_exists().unwrap_or(false);
    if !running {
        return usage_text(None, max);
    }
    match win::disk_space(&config.root()) {
        Ok(space) => usage_text(Some(space.used()), space.total),
        Err(_) => format!(
            "RAMDisk — Cache: unavailable / {}",
            crate::watchdog::format_bytes(max)
        ),
    }
}

pub fn state() -> State {
    let mut state = settings::load()
        .and_then(|config| inspect(&config))
        .unwrap_or_default();
    state.busy = BUSY.load(Ordering::Acquire);
    state
}

pub fn dispatch(action: Action) {
    let control = action != Action::Open;
    if control && BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Err(error) = thread::Builder::new().spawn(move || {
        let result = execute(action);
        if control {
            BUSY.store(false, Ordering::Release);
        }
        if let Err(error) = result {
            win::message_box("RAMDisk", &error.to_string());
        }
    }) {
        if control {
            BUSY.store(false, Ordering::Release);
        }
        win::message_box("RAMDisk", &error.to_string());
    }
}

fn execute(action: Action) -> win::Result<()> {
    if action == Action::Open {
        if crate::instance::focus_existing() {
            return Ok(());
        }
        Command::new(runtime::verify_controller_for_elevation()?)
            .arg("gui")
            .spawn()?;
        return Ok(());
    }
    if action == Action::Stop && !win::confirm_stop() {
        return Ok(());
    }
    let config = settings::load()?;
    if !inspect(&config)?.allows(action) {
        return Err("RAMDisk status changed. Reopen the tray menu.".into());
    }
    match action {
        Action::Start => win::run_elevated(&["start"])?,
        Action::Stop => win::run_elevated(&["stop"])?,
        Action::Repair => {
            let backend = dependencies::default_backend()?;
            if !backend.is_file() {
                return Err(
                    "MemFs not found. Use Open Window > Setup to select memefs-x64.exe.".into(),
                );
            }
            return win::run_elevated(&["install", backend.to_str().ok_or("Invalid MemFs path")?]);
        }
        Action::Open => unreachable!(),
    }
    if !gui::wait_for(&config, action == Action::Start) {
        return Err(
            "RAMDisk did not reach the requested state. Check Overview and the watchdog status."
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an interactive desktop with Explorer and no other RAMDisk tray"]
    fn live_tray_opens_and_closes_without_watchdog() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
        };
        let worker = thread::spawn(|| crate::tray_ui::run().map_err(|e| e.to_string()));
        for _ in 0..50 {
            thread::sleep(std::time::Duration::from_millis(100));
            if worker.is_finished() {
                panic!("Tray exited early: {:?}", worker.join().unwrap());
            }
            unsafe {
                let hwnd = FindWindowW(windows_sys::w!("RAMDiskTrayWindow"), std::ptr::null());
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == std::process::id() {
                    assert_ne!(PostMessageW(hwnd, WM_CLOSE, 0, 0), 0);
                    worker.join().unwrap().unwrap();
                    return;
                }
            }
        }
        panic!("No tray window in test process");
    }

    #[test]
    fn tooltip_shows_cache_usage_and_maximum() {
        assert_eq!(
            usage_text(Some(1024 * 1024 * 1024), 16 * 1024 * 1024 * 1024),
            "RAMDisk — Cache: 1.0 GiB / 16.0 GiB"
        );
        assert_eq!(
            usage_text(None, 16 * 1024 * 1024 * 1024),
            "RAMDisk — Cache: stopped / 16.0 GiB"
        );
    }

    #[test]
    fn controls_follow_drive_and_repair_state() {
        for (known, busy, running, repair, expected) in [
            (false, false, false, false, None),
            (true, true, true, false, None),
            (true, false, true, false, Some(Action::Stop)),
            (true, false, false, true, Some(Action::Repair)),
            (true, false, false, false, Some(Action::Start)),
        ] {
            let state = State {
                known,
                busy,
                running,
                repair,
            };
            assert!(state.allows(Action::Open));
            for action in [Action::Start, Action::Stop, Action::Repair] {
                assert_eq!(state.allows(action), Some(action) == expected);
            }
        }
    }
}

use crate::{
    dependencies, settings, tasks,
    windows::{self as win, Result},
};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke,
    TextStyle, Vec2,
};
use ramdisk::config::{Config, MAX_FALLBACK_MESSAGE, MAX_RAM_GIB, MIN_RAM_GIB};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const BG: Color32 = Color32::from_rgb(0x10, 0x10, 0x11);
const SIDEBAR: Color32 = Color32::from_rgb(0x15, 0x15, 0x17);
const PANEL: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1f);
const INPUT: Color32 = Color32::from_rgb(0x0d, 0x0d, 0x0f);
const WIDGET: Color32 = Color32::from_rgb(0x23, 0x23, 0x28);
const HOVER: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x36);
const BORDER: Color32 = Color32::from_rgb(0x2a, 0x2a, 0x30);
const TEXT: Color32 = Color32::from_rgb(0xf4, 0xf4, 0xf5);
const MUTED: Color32 = Color32::from_rgb(0xa1, 0xa1, 0xaa);
const ACCENT: Color32 = Color32::from_rgb(0xfa, 0xb2, 0x83);
const ON_ACCENT: Color32 = Color32::from_rgb(0x1a, 0x12, 0x0c);
const SUCCESS: Color32 = Color32::from_rgb(0x86, 0xef, 0xac);
const WARNING: Color32 = Color32::from_rgb(0xfc, 0xd3, 0x4d);
const ERROR: Color32 = Color32::from_rgb(0xfc, 0xa5, 0xa5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Folders,
    Settings,
    Setup,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserSetup {
    Hidden,
    Firefox,
    Chromium,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Info,
    Success,
    Error,
}

struct Notice {
    kind: NoticeKind,
    text: String,
}

impl Notice {
    fn info(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Info,
            text: text.into(),
        }
    }
    fn success(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Success,
            text: text.into(),
        }
    }
    fn error(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Error,
            text: text.into(),
        }
    }
}

#[derive(Clone, Copy)]
enum Confirm {
    Stop,
    Uninstall,
    WinFspUninstall,
    Update,
}

enum UpdateCheck {
    Checking,
    Current,
    Available(String),
    Error(String),
}

struct Status {
    installed: bool,
    tasks: bool,
    needs_repair: bool,
    present: bool,
    mounted: bool,
    status_known: bool,
    admin: bool,
}

struct DependencyStatus {
    memfs: std::result::Result<(), String>,
    winfsp: std::result::Result<(), String>,
}

enum SessionRefresh {
    Session(Option<crate::statistics::Session>),
    Stopped,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Start,
    Stop,
    Install,
    Uninstall,
    Apply,
    WinFspInstall,
    WinFspUninstall,
    UpdatePrepare,
}

impl JobKind {
    fn status(self) -> &'static str {
        match self {
            Self::Start => "Starting RAM disk...",
            Self::Stop => "Stopping RAM disk...",
            Self::Install => "Installing RAM disk...",
            Self::Uninstall => "Uninstalling tasks...",
            Self::Apply => "Applying settings...",
            Self::WinFspInstall => "Installing WinFsp...",
            Self::WinFspUninstall => "Removing WinFsp...",
            Self::UpdatePrepare => "Preparing update...",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Stop => "Stop",
            Self::Install => "Installation",
            Self::Uninstall => "Uninstallation",
            Self::Apply => "Settings apply",
            Self::WinFspInstall => "WinFsp installation",
            Self::WinFspUninstall => "WinFsp removal",
            Self::UpdatePrepare => "Update preparation",
        }
    }
}

struct PendingJob {
    kind: JobKind,
    rx: Receiver<Notice>,
}

pub struct App {
    ctx: egui::Context,
    page: Page,
    saved: Config,
    draft: Config,
    installed: bool,
    tasks: bool,
    needs_repair: bool,
    present: bool,
    mounted: bool,
    status_known: bool,
    session: Option<crate::statistics::Session>,
    notice: Option<Notice>,
    confirm: Option<Confirm>,
    backend: String,
    memfs_check: std::result::Result<(), String>,
    winfsp_check: std::result::Result<(), String>,
    admin: bool,
    system_drive: Option<char>,
    status_rx: Option<Receiver<Status>>,
    session_rx: Option<Receiver<SessionRefresh>>,
    session_refresh_enabled: Option<Arc<AtomicBool>>,
    deps_rx: Option<Receiver<DependencyStatus>>,
    job: Option<PendingJob>,
    profiles: Vec<crate::profiles::Profile>,
    profiles_rx: Option<Receiver<crate::profiles::Profile>>,
    browser_setup: BrowserSetup,
    browser_states: Vec<crate::browser_cache::BrowserState>,
    browser_states_error: Option<String>,
    update_check: UpdateCheck,
    update_attempts: u8,
    update_rx: Option<Receiver<std::result::Result<Option<String>, String>>>,
    close_for_update: bool,
    update_close_at: Option<Instant>,
    updating: bool,
    update_request_id: Option<String>,
    update_progress: Option<crate::update::UpdateProgress>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_style(&cc.egui_ctx);
        let backend = dependencies::default_backend()
            .ok()
            .filter(|path| path.is_file())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let saved = settings::load().unwrap_or_else(|_| Config::default());
        let (browser_states, browser_states_error) =
            match crate::browser_cache::states(&saved) {
                Ok(states) => (states, None),
                Err(error) => (Vec::new(), Some(error)),
            };
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            page: Page::Overview,
            draft: saved.clone(),
            saved,
            installed: false,
            tasks: false,
            needs_repair: false,
            present: false,
            mounted: false,
            status_known: false,
            session: None,
            notice: None,
            confirm: None,
            memfs_check: Err("Not checked yet".into()),
            winfsp_check: Err("Not checked yet".into()),
            backend,
            admin: win::is_admin(),
            system_drive: win::system_drive(),
            status_rx: None,
            session_rx: None,
            session_refresh_enabled: None,
            deps_rx: None,
            job: None,
            profiles: Vec::new(),
            profiles_rx: None,
            browser_setup: BrowserSetup::Hidden,
            browser_states,
            browser_states_error,
            update_check: UpdateCheck::Checking,
            update_attempts: 0,
            update_rx: None,
            close_for_update: false,
            update_close_at: None,
            updating: false,
            update_request_id: None,
            update_progress: None,
        };
        app.refresh_async();
        app.check_dependencies_async();
        app.check_update_async();
        app
    }

    fn busy(&self) -> bool {
        self.status_rx.is_some()
            || self.deps_rx.is_some()
            || self.job.is_some()
            || self.updating
    }

    fn spawn_job(&mut self, kind: JobKind, work: impl FnOnce() -> Notice + Send + 'static) {
        if self.job.is_some() {
            return;
        }
        let ctx = self.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.job = Some(PendingJob { kind, rx });
        self.notice = None;
        thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    fn refresh_async(&mut self) {
        if self.status_rx.is_some() {
            return;
        }
        let config = self.saved.clone();
        let ctx = self.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.status_rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(read_status(&config));
            ctx.request_repaint();
        });
    }

    fn refresh_session_async(&mut self) {
        if !self.mounted || self.page != Page::Overview {
            if let Some(enabled) = &self.session_refresh_enabled {
                enabled.store(false, Ordering::Relaxed);
            }
        } else if self.session_rx.is_none() {
            let enabled = Arc::new(AtomicBool::new(true));
            let worker_enabled = enabled.clone();
            let config = self.saved.clone();
            let ctx = self.ctx.clone();
            let (tx, rx) = mpsc::channel();
            self.session_rx = Some(rx);
            self.session_refresh_enabled = Some(enabled);
            thread::spawn(move || {
                while worker_enabled.load(Ordering::Relaxed) {
                    if tx
                        .send(SessionRefresh::Session(crate::statistics::read_session(&config)))
                        .is_err()
                    {
                        return;
                    }
                    ctx.request_repaint();
                    thread::sleep(Duration::from_secs(3));
                }
                let _ = tx.send(SessionRefresh::Stopped);
                ctx.request_repaint();
            });
        }
    }

    fn check_dependencies_async(&mut self) {
        if self.deps_rx.is_some() {
            return;
        }
        let backend = self.backend.clone();
        let ctx = self.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.deps_rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(read_dependencies(&backend));
            ctx.request_repaint();
        });
    }

    fn check_update_async(&mut self) {
        if self.update_rx.is_some() || self.update_attempts >= crate::update::MAX_CHECK_ATTEMPTS {
            return;
        }
        self.update_attempts += 1;
        self.update_check = UpdateCheck::Checking;
        let ctx = self.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        thread::spawn(move || {
            let result = crate::update::check_latest(env!("CARGO_PKG_VERSION"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn start_update(&mut self, version: String) {
        if self.job.is_some() || self.updating {
            return;
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let request_id = format!("{}-{nonce}", std::process::id());
        self.updating = true;
        self.update_close_at = None;
        self.update_progress = None;
        self.update_request_id = Some(request_id.clone());
        let arguments = vec![
            "update-prepare".to_string(),
            "--version".to_string(),
            version,
            "--requester-pid".to_string(),
            std::process::id().to_string(),
            "--request-id".to_string(),
            request_id,
        ];
        self.spawn_job(JobKind::UpdatePrepare, move || {
            let refs: Vec<&str> = arguments.iter().map(String::as_str).collect();
            match win::run_elevated(&refs) {
                Ok(()) => Notice::success("Update worker started."),
                Err(error) => Notice::error(error.to_string()),
            }
        });
    }

    fn update_section(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy();
        let mut retry = false;
        let mut update = false;
        card(ui, |ui| {
            section_title(ui, "Updates");
            ui.label(
                RichText::new(format!(
                    "Current version: v{}",
                    env!("CARGO_PKG_VERSION")
                ))
                .size(13.0)
                .color(MUTED),
            );
            match &self.update_check {
                UpdateCheck::Checking => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Checking GitHub releases...").size(13.0).color(ACCENT));
                    });
                }
                UpdateCheck::Current => {
                    ui.label(RichText::new("RAMDisk is up to date.").size(13.0).color(SUCCESS));
                }
                UpdateCheck::Available(version) => {
                    ui.label(
                        RichText::new(format!("Update available: v{version}"))
                            .size(14.0)
                            .strong()
                            .color(SUCCESS),
                    );
                    ui.label(
                        RichText::new(
                            "Update now locks the app, shows progress while verifying and installing the checksum-verified release, stops RAM disk tasks safely, restarts tasks if they were running, and reopens the app.",
                        )
                        .size(12.0)
                        .color(MUTED),
                    );
                    if primary_button(ui, !busy, "Update now").clicked() {
                        update = true;
                    }
                }
                UpdateCheck::Error(error) => {
                    ui.label(RichText::new(error).size(12.5).color(ERROR));
                    let left = crate::update::MAX_CHECK_ATTEMPTS.saturating_sub(self.update_attempts);
                    if left > 0 {
                        if secondary_button(ui, !busy, "Retry").clicked() {
                            retry = true;
                        }
                        ui.label(
                            RichText::new(format!(
                                "{left} retry attempt{} left for this app launch.",
                                if left == 1 { "" } else { "s" }
                            ))
                            .size(12.0)
                            .color(MUTED),
                        );
                    } else {
                        ui.label(
                            RichText::new("Retry limit reached for this app launch to protect the GitHub API rate limit.")
                                .size(12.0)
                                .color(WARNING),
                        );
                    }
                }
            }
            ui.label(
                RichText::new(
                    "A scheduled task checks once per day without opening the app; staged updates apply before the RAM disk service mounts on its next start.",
                )
                .size(12.0)
                .color(MUTED),
            );
        });
        if retry {
            self.check_update_async();
        }
        if update {
            self.confirm = Some(Confirm::Update);
        }
    }

    fn scan_profiles(&mut self) {
        if self.profiles_rx.is_some() {
            return;
        }
        self.profiles.clear();
        let ctx = self.ctx.clone();
        let config = self.saved.clone();
        let (tx, rx) = mpsc::channel();
        self.profiles_rx = Some(rx);
        thread::spawn(move || {
            crate::profiles::scan(tx, config);
            ctx.request_repaint();
        });
    }

    fn run_winfsp_action(&mut self, install: bool) {
        if self.job.is_some() {
            return;
        }
        let msi = if install {
            match win::pick_file(
                "Select winfsp-2.2.26323.msi",
                "WinFsp installer\0*.msi\0",
            ) {
                Ok(Some(path)) => Some(path),
                Ok(None) => return,
                Err(error) => {
                    self.notice = Some(Notice::error(error.to_string()));
                    return;
                }
            }
        } else {
            None
        };
        let kind = if install {
            JobKind::WinFspInstall
        } else {
            JobKind::WinFspUninstall
        };
        self.spawn_job(kind, move || match dependencies::manage_winfsp(msi) {
            Ok(message) => {
                let lower = message.to_ascii_lowercase();
                if lower.contains("cancel") || lower.contains("restart") {
                    Notice::info(message)
                } else {
                    Notice::success(message)
                }
            }
            Err(error) => Notice::error(error),
        });
    }

    fn poll_background(&mut self) {
        let mut scanned_profiles = Vec::new();
        let mut profiles_done = false;
        if let Some(rx) = &self.profiles_rx {
            loop {
                match rx.try_recv() {
                    Ok(profile) => scanned_profiles.push(profile),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        profiles_done = true;
                        break;
                    }
                }
            }
        }
        for profile in scanned_profiles {
            if let Some(existing) = self
                .profiles
                .iter_mut()
                .find(|existing| existing.path.eq_ignore_ascii_case(&profile.path))
            {
                *existing = profile;
            } else {
                self.profiles.push(profile);
            }
        }
        if profiles_done {
            self.profiles_rx = None;
        }
        let status_result = self.status_rx.as_ref().map(|rx| match rx.try_recv() {
            Ok(status) => Ok(Some(status)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        });
        match status_result {
            Some(Ok(Some(status))) => {
                self.status_rx = None;
                self.installed = status.installed;
                self.tasks = status.tasks;
                self.needs_repair = status.needs_repair;
                self.present = status.present;
                self.mounted = status.mounted;
                self.admin = status.admin;
                self.status_known = status.status_known;
                if !self.mounted {
                    self.session = None;
                }
            }
            Some(Err(())) => {
                self.status_rx = None;
                self.status_known = false;
                self.notice = Some(Notice::error("Status check stopped unexpectedly."));
            }
            _ => {}
        }

        let mut session_worker_stopped = false;
        if let Some(rx) = &self.session_rx {
            loop {
                match rx.try_recv() {
                    Ok(SessionRefresh::Session(session)) => {
                        if self.mounted && self.page == Page::Overview {
                            self.session = session;
                        }
                    }
                    Ok(SessionRefresh::Stopped) | Err(TryRecvError::Disconnected) => {
                        session_worker_stopped = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        if session_worker_stopped {
            self.session_rx = None;
            self.session_refresh_enabled = None;
        }

        let deps_result = self.deps_rx.as_ref().map(|rx| match rx.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        });
        match deps_result {
            Some(Ok(Some(result))) => {
                self.deps_rx = None;
                self.memfs_check = result.memfs;
                self.winfsp_check = result.winfsp;
            }
            Some(Err(())) => {
                self.deps_rx = None;
                self.notice = Some(Notice::error("Dependency check stopped unexpectedly."));
            }
            _ => {}
        }

        let update_result = self.update_rx.as_ref().map(|rx| match rx.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        });
        match update_result {
            Some(Ok(Some(Ok(Some(version))))) => {
                self.update_rx = None;
                self.update_check = UpdateCheck::Available(version);
            }
            Some(Ok(Some(Ok(None)))) => {
                self.update_rx = None;
                self.update_check = UpdateCheck::Current;
            }
            Some(Ok(Some(Err(error)))) => {
                self.update_rx = None;
                self.update_check = UpdateCheck::Error(error);
            }
            Some(Err(())) => {
                self.update_rx = None;
                self.update_check = UpdateCheck::Error("Update check stopped unexpectedly.".into());
            }
            _ => {}
        }

        let job_result = self.job.as_ref().and_then(|job| match job.rx.try_recv() {
            Ok(notice) => Some((job.kind, Some(notice))),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some((job.kind, None)),
        });
        if let Some((kind, outcome)) = job_result {
            self.job = None;
            if kind == JobKind::UpdatePrepare {
                let succeeded = outcome
                    .as_ref()
                    .is_some_and(|notice| notice.kind == NoticeKind::Success);
                if !succeeded && self.updating {
                    self.updating = false;
                    self.update_request_id = None;
                    self.update_progress = None;
                    self.notice = Some(outcome.unwrap_or_else(|| {
                        Notice::error(format!("{} stopped unexpectedly.", kind.name()))
                    }));
                }
            } else {
                self.notice = Some(outcome.unwrap_or_else(|| {
                    Notice::error(format!("{} stopped unexpectedly.", kind.name()))
                }));
                match kind {
                    JobKind::Start | JobKind::Stop => self.refresh_async(),
                    JobKind::Install => {
                        if let Ok(path) = tasks::managed_backend() {
                            self.backend = path.to_string_lossy().into_owned();
                        }
                        self.check_dependencies_async();
                        self.sync_from_disk();
                    }
                    JobKind::Uninstall | JobKind::Apply => self.sync_from_disk(),
                    JobKind::WinFspInstall | JobKind::WinFspUninstall => {
                        self.check_dependencies_async();
                    }
                    JobKind::UpdatePrepare => unreachable!(),
                }
            }
        }

        if self.updating && !self.close_for_update {
            let request_id = self.update_request_id.clone();
            if let Some(request_id) = request_id.as_deref() {
                if let Some(progress) = crate::update::read_progress(request_id) {
                    match progress.phase {
                        crate::update::UpdatePhase::Failed => {
                            let message = progress
                                .error
                                .clone()
                                .unwrap_or_else(|| progress.message.clone());
                            self.updating = false;
                            self.update_close_at = None;
                            self.update_request_id = None;
                            self.update_progress = None;
                            self.notice = Some(Notice::error(message));
                        }
                        crate::update::UpdatePhase::Restarting => {
                            self.update_progress = Some(progress);
                            self.update_close_at
                                .get_or_insert_with(|| Instant::now() + Duration::from_millis(250));
                        }
                        _ => self.update_progress = Some(progress),
                    }
                }
            }
        }
        if self
            .update_close_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.close_for_update = true;
        }
    }

    fn sync_from_disk(&mut self) {
        match settings::load() {
            Ok(config) => {
                self.saved = config.clone();
                self.draft = config;
            }
            Err(error) => {
                self.notice = Some(Notice::error(format!("Could not read settings: {error}")));
            }
        }
        let _ = self.refresh_browser_states();
        self.refresh_async();
    }

    fn refresh_browser_states(&mut self) -> std::result::Result<(), String> {
        match crate::browser_cache::states(&self.saved) {
            Ok(states) => {
                self.browser_states = states;
                self.browser_states_error = None;
                Ok(())
            }
            Err(error) => {
                self.browser_states.clear();
                self.browser_states_error = Some(error.clone());
                Err(error)
            }
        }
    }

    fn dependencies_ready(&self) -> bool {
        self.deps_rx.is_none() && self.memfs_check.is_ok() && self.winfsp_check.is_ok()
    }

    fn start_ramdisk(&mut self) {
        let config = self.saved.clone();
        self.spawn_job(JobKind::Start, move || match win::run_elevated(&["start"]) {
            Ok(()) => {
                if wait_for(&config, true) {
                    Notice::success(
                        "RAM disk started. TEMP and TMP now point to the RAM disk.",
                    )
                } else {
                    Notice::error(
                        "Start was requested, but the RAM disk did not become ready. Check dependencies and the watchdog status.",
                    )
                }
            }
            Err(error) => Notice::error(error.to_string()),
        });
    }

    fn stop_ramdisk(&mut self) {
        let old = self.saved.clone();
        self.session = None;
        if let Some(enabled) = &self.session_refresh_enabled {
            enabled.store(false, Ordering::Relaxed);
        }
        self.spawn_job(JobKind::Stop, move || {
            let session = crate::statistics::snapshot(&old);
            match win::run_elevated(&["stop"]) {
                Ok(()) => {
                    if wait_for(&old, false) {
                        let mut message =
                            "RAM disk stopped. Original TEMP and TMP settings are restored."
                                .to_string();
                        if let Some(session) = session {
                            message.push(' ');
                            message.push_str(&session.summary());
                        }
                        Notice::success(message)
                    } else {
                        Notice::error(
                            "Stop was requested, but the drive is still present. Check for a stale backend process.",
                        )
                    }
                }
                Err(error) => Notice::error(error.to_string()),
            }
        });
    }

    fn uninstall(&mut self) {
        self.spawn_job(JobKind::Uninstall, || match win::run_elevated(&["uninstall"]) {
            Ok(()) => Notice::success(
                "Tasks removed. Original TEMP and TMP settings were restored; runtime files remain in the protected application folder.",
            ),
            Err(error) => Notice::error(error.to_string()),
        });
    }

    fn install(&mut self) {
        let backend = self.backend.trim().to_string();
        if backend.is_empty() {
            self.notice = Some(Notice::error(
                "Select memefs-x64.exe using ... -> Browse.",
            ));
            return;
        }
        let config = self.saved.clone();
        self.spawn_job(JobKind::Install, move || {
            match win::run_elevated(&["install", &backend]) {
                Ok(()) => {
                    if wait_for(&config, true) {
                        Notice::success("RAMDisk installed and started.")
                    } else {
                        Notice::info(
                            "RAMDisk installed. The RAM disk did not become ready yet; check Setup and Overview.",
                        )
                    }
                }
                Err(error) => Notice::error(error.to_string()),
            }
        });
    }

    fn save_settings(&mut self) {
        let mut next = self.draft.clone();
        next.normalize();
        if let Err(error) = crate::redirects::validate_config(&next) {
            self.notice = Some(Notice::error(error));
            return;
        }
        let Some(base) = env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
            self.notice = Some(Notice::error("LOCALAPPDATA is not available"));
            return;
        };
        let path = base
            .join("RAMDisk")
            .join(format!("pending-config-{}.json", std::process::id()));
        if let Err(error) = next.save(&path) {
            self.notice = Some(Notice::error(error));
            return;
        }
        let arg = path.to_string_lossy().into_owned();
        let had_tasks = self.tasks;
        let folders_only = self.saved.differs_only_in_redirect_folders(&next);
        self.spawn_job(JobKind::Apply, move || {
            let result = win::run_elevated(&["apply", &arg]);
            let _ = fs::remove_file(&path);
            match result {
                Ok(()) => Notice::success(if had_tasks && folders_only {
                    "Folder settings saved. The watchdog is reconciling changes without stopping the RAM disk; busy folders will retry."
                } else if had_tasks {
                    "Settings applied. Installed tasks were recreated in the stopped state; start the RAM disk to use the new settings."
                } else {
                    "Settings saved."
                }),
                Err(error) => Notice::error(error.to_string()),
            }
        });
    }

    fn run_confirm(&mut self, action: Confirm) {
        match action {
            Confirm::Stop => self.stop_ramdisk(),
            Confirm::Uninstall => self.uninstall(),
            Confirm::WinFspUninstall => self.run_winfsp_action(false),
            Confirm::Update => {
                if let UpdateCheck::Available(version) = &self.update_check {
                    let version = version.clone();
                    self.start_update(version);
                }
            }
        }
    }

    fn state_label(&self) -> (&'static str, Color32) {
        if self.status_rx.is_some() {
            ("Checking...", ACCENT)
        } else if !self.installed {
            if self.needs_repair {
                ("Needs repair", WARNING)
            } else {
                ("Not set up", MUTED)
            }
        } else if self.mounted {
            ("Running", SUCCESS)
        } else if self.present {
            ("Drive in use", WARNING)
        } else {
            ("Stopped", WARNING)
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
            paint_logo(ui.painter(), rect);
            ui.vertical(|ui| {
                ui.label(RichText::new("RAMDisk").size(16.0).strong().color(TEXT));
                ui.label(
                    RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .size(11.0)
                        .color(MUTED),
                );
            });
        });
        ui.add_space(22.0);
        let (label, color) = self.state_label();
        egui::Frame::new()
            .fill(WIDGET)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    status_dot(ui, color);
                    ui.label(RichText::new(label).size(12.0).color(TEXT));
                });
            });
        ui.add_space(22.0);
        for (page, title) in [
            (Page::Overview, "Overview"),
            (Page::Folders, "Folders"),
            (Page::Settings, "Settings"),
            (Page::Setup, "Setup"),
        ] {
            let selected = self.page == page;
            let fill = if selected {
                Color32::from_rgb(0x26, 0x24, 0x22)
            } else {
                Color32::TRANSPARENT
            };
            let text = RichText::new(title)
                .size(14.0)
                .color(if selected { ACCENT } else { TEXT });
            let button = egui::Button::new(text)
                .fill(fill)
                .stroke(Stroke::NONE)
                .corner_radius(8)
                .min_size(Vec2::new(ui.available_width(), 34.0));
            if ui.add(button).clicked() {
                self.page = page;
                if page == Page::Folders {
                    self.scan_profiles();
                }
            }
        }
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.label(
                RichText::new(if self.admin {
                    "Administrator"
                } else {
                    "Standard user"
                })
                .size(11.0)
                .color(MUTED),
            );
            ui.label(
                RichText::new(
                    settings::config_path()
                        .map(|path| path.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| r"%ProgramData%\RAMDisk\config.json".into()),
                )
                .size(10.5)
                .color(MUTED),
            );
            ui.add_space(4.0);
        });
    }

    fn header(&self, ui: &mut egui::Ui, title: &str, subtitle: &str) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(26.0).strong().color(TEXT));
                ui.label(RichText::new(subtitle).size(13.0).color(MUTED));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (label, color) = self.state_label();
                pill(ui, label, color);
            });
        });
        ui.add_space(16.0);
        if let Some(job) = &self.job {
            egui::Frame::new()
                .fill(Color32::from_rgb(0x27, 0x20, 0x1a))
                .stroke(Stroke::new(1.0, Color32::from_rgb(0x5b, 0x3d, 0x27)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(job.kind.status())
                                .size(12.5)
                                .color(ACCENT),
                        );
                    });
                });
            ui.add_space(12.0);
        }
        if let Some(notice) = &self.notice {
            notice_banner(ui, notice);
            ui.add_space(12.0);
        }
    }

    fn overview(&mut self, ui: &mut egui::Ui) {
        self.header(
            ui,
            "Overview",
            "Your RAM-backed temporary workspace on Windows.",
        );
        let busy = self.busy();
        let status_checking = self.status_rx.is_some();
        card(ui, |ui| {
            let (title, description) = if status_checking {
                (
                    "Checking status",
                    "Reading the current RAM disk and task state...",
                )
            } else if !self.installed && self.needs_repair {
                (
                    "Installation needs repair",
                    "Open Setup and choose Repair RAMDisk to validate and restore the protected runtime files and tasks.",
                )
            } else if !self.installed {
                (
                    "Not set up yet",
                    "Install WinFsp and select MemFs, then open Setup to install the RAM disk tasks.",
                )
            } else if self.mounted {
                (
                    "RAM disk active",
                    "TEMP and TMP point to the RAM disk. Files disappear when it stops or Windows restarts.",
                )
            } else if self.present {
                (
                    "Drive letter in use",
                    "The configured drive is still present but not ready. Stop it or choose another drive letter in Settings.",
                )
            } else {
                (
                    "Installed and stopped",
                    "Tasks are registered. Start the RAM disk to redirect TEMP and TMP.",
                )
            };
            ui.label(RichText::new(title).size(20.0).strong().color(TEXT));
            ui.label(RichText::new(description).size(13.0).color(MUTED));
            ui.add_space(14.0);
            ui.label(
                RichText::new(format!(
                    "{}  ->  {}",
                    self.saved.root(),
                    self.saved.temp_dir()
                ))
                .monospace()
                .size(13.0)
                .color(ACCENT),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if secondary_button(ui, !busy, "Refresh").clicked() {
                    self.refresh_async();
                    self.notice = None;
                }
                if primary_button(ui, !busy && self.installed && !self.present, "Start").clicked() {
                    self.start_ramdisk();
                }
                if danger_button(ui, !busy && self.present, "Stop").clicked() {
                    self.confirm = Some(Confirm::Stop);
                }
                if secondary_button(ui, !busy && self.mounted, "Open folder").clicked() {
                    if let Err(error) = win::open_folder(&self.saved.temp_dir()) {
                        self.notice = Some(Notice::error(error.to_string()));
                    }
                }
            });
        });
        if let UpdateCheck::Available(version) = &self.update_check {
            let version = version.clone();
            let mut update_clicked = false;
            ui.add_space(14.0);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(format!("Update available: v{version}")).size(16.0).strong().color(SUCCESS));
                        ui.label(RichText::new("Updates close and reopen RAMDisk after verified installation. See Setup for details.").size(12.5).color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, !busy, "Update now").clicked() {
                            update_clicked = true;
                        }
                    });
                });
            });
            if update_clicked {
                self.confirm = Some(Confirm::Update);
            }
        }
        if !self.saved.pending_redirect_restore.is_empty() {
            let pending = self.saved.pending_redirect_restore.clone();
            let errors = crate::redirect_state::current_user_path()
                .and_then(|path| crate::redirect_state::load_path(&path))
                .map(|state| state.last_errors)
                .unwrap_or_default();
            ui.add_space(14.0);
            card(ui, |ui| {
                section_title(ui, "Pending folder restore");
                ui.label(
                    RichText::new(
                        "TEMP/TMP remain on the SSD until these folder restores complete. Close programs using the folders; the watchdog retries automatically.",
                    )
                    .size(12.5)
                    .color(WARNING),
                );
                for folder in pending {
                    ui.label(RichText::new(folder).size(12.0).monospace().color(TEXT));
                }
                for error in errors {
                    ui.label(RichText::new(error).size(11.5).color(ERROR));
                }
            });
        }
        ui.add_space(14.0);
        card(ui, |ui| {
            section_title(ui, "Session writes");
            if let Some(session) = self.session {
                let elapsed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|now| now.as_secs().saturating_sub(session.started))
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!(
                        "{} · uptime {}h {:02}m",
                        session.summary(),
                        elapsed / 3600,
                        elapsed / 60 % 60
                    ))
                    .size(14.0)
                    .color(TEXT),
                );
                self.ctx.request_repaint_after(Duration::from_secs(1));
            } else {
                ui.label(
                    RichText::new("Session write estimate unavailable.")
                        .size(13.0)
                        .color(MUTED),
                );
            }
            ui.label(
                RichText::new("Logical writes measured; this is not a measure of physical SSD savings.")
                    .size(12.0)
                    .color(MUTED),
            );
        });
        ui.add_space(14.0);
        ui.columns(2, |columns| {
            stat_card(
                &mut columns[0],
                "Drive",
                &self.saved.root(),
                "Mounted volume",
            );
            stat_card(
                &mut columns[1],
                "Temp folder",
                &self.saved.temp_dir(),
                "Redirected user TEMP/TMP",
            );
        });
        ui.add_space(14.0);
        ui.columns(2, |columns| {
            stat_card(
                &mut columns[0],
                "RAM limit",
                &format!("{} GiB", self.saved.ram_gib),
                "Filesystem size budget",
            );
            stat_card(
                &mut columns[1],
                "Autostart",
                if self.saved.autostart {
                    "Enabled"
                } else {
                    "Disabled"
                },
                "Start with Windows",
            );
        });
        ui.add_space(14.0);
        card(ui, |ui| {
            section_title(ui, "Automatic fallback");
            ui.label(
                RichText::new(
                    "If the RAM disk stops, becomes unhealthy, or its watchdog fails, RAMDisk restores your original user TEMP and TMP values and shows a notification. Running apps keep their own environment until restarted.",
                )
                .size(13.0)
                .color(MUTED),
            );
            ui.add_space(8.0);
            if self.saved.fallback_message.trim().is_empty() {
                ui.label(
                    RichText::new("No extra fallback message configured.")
                        .size(12.0)
                        .color(MUTED),
                );
            } else {
                ui.label(RichText::new("Extra message shown on fallback:").size(12.0).color(MUTED));
                egui::Frame::new()
                    .fill(INPUT)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(RichText::new(&self.saved.fallback_message).size(13.0).color(TEXT));
                    });
            }
            if !status_checking && !self.installed {
                ui.add_space(10.0);
                if secondary_button(ui, true, "Open Setup").clicked() {
                    self.page = Page::Setup;
                }
            }
        });
    }

    fn folders(&mut self, ui: &mut egui::Ui) {
        self.header(
            ui,
            "Folders",
            "Redirect selected folders onto the RAM disk while it is running.",
        );
        let mut normalized = self.draft.clone();
        normalized.normalize();
        let validation = crate::redirects::validate_config(&normalized);
        let changed = normalized != self.saved;
        let folders_only = self.saved.differs_only_in_redirect_folders(&normalized);
        let busy = self.busy();
        let mut add_clicked = false;
        let mut remove: Option<usize> = None;
        let mut save_clicked = false;
        let mut discard_clicked = false;
        card(ui, |ui| {
            section_title(ui, "Redirected folders");
            ui.label(
                RichText::new(
                    "Each listed folder is replaced by a directory junction to the RAM disk while RAMDisk is running. Its existing contents are deleted when the redirect is applied; files created while redirected are volatile and lost when the RAM disk stops or falls back. Restoring a redirect removes the junction and recreates an empty disk folder.",
                )
                .size(13.0)
                .color(MUTED),
            );
            ui.add_space(10.0);
            if self.draft.redirect_folders.is_empty() {
                ui.label(
                    RichText::new("No folders are redirected yet.")
                        .size(13.0)
                        .color(MUTED),
                );
            }
            for (index, folder) in self.draft.redirect_folders.iter().enumerate() {
                egui::Frame::new()
                    .fill(INPUT)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(folder).monospace().size(12.5).color(TEXT),
                                );
                                let target = crate::redirects::target_path(&normalized, folder)
                                    .unwrap_or_else(|_| "Invalid path".into());
                                ui.label(
                                    RichText::new(format!("Target: {target}"))
                                        .monospace()
                                        .size(11.5)
                                        .color(MUTED),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if secondary_button(ui, !busy, "Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
            }
            ui.add_space(4.0);
            if secondary_button(ui, !busy, "Add folder...").clicked() {
                add_clicked = true;
            }
        });
        ui.add_space(14.0);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, "Cache profiles");
                if secondary_button(ui, self.profiles_rx.is_none(), "Refresh").clicked() {
                    self.scan_profiles();
                }
            });
            egui::Frame::new()
                .fill(Color32::from_rgb(0x20, 0x2a, 0x36))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(crate::profiles::selection_summary(
                            &self.profiles,
                            &self.draft.redirect_folders,
                        ))
                        .size(15.0)
                        .strong()
                        .color(TEXT),
                    );
                });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Choose Save & apply after selecting profiles. Folder-only changes apply live; other settings changes stop the disk and lose volatile files.",
                )
                .size(12.0)
                .color(WARNING),
            );
            if self.profiles_rx.is_some() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Scanning profiles...")
                        .size(12.0)
                        .color(MUTED),
                );
                self.ctx.request_repaint_after(Duration::from_millis(100));
            }
            for profile in &self.profiles {
                let selected = self
                    .draft
                    .redirect_folders
                    .iter()
                    .any(|folder| folder.eq_ignore_ascii_case(&profile.path));
                let mut enabled = selected;
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut enabled, "").changed() {
                        if enabled {
                            let result = (|| -> std::result::Result<Config, String> {
                                let mut candidate = self.draft.clone();
                                candidate.normalize();
                                let source = crate::redirects::validate_pick(
                                    &profile.path,
                                    &candidate,
                                )?;
                                candidate.redirect_folders.push(source);
                                crate::redirects::validate_config(&candidate)?;
                                Ok(candidate)
                            })();
                            match result {
                                Ok(candidate) => self.draft = candidate,
                                Err(error) => self.notice = Some(Notice::error(error)),
                            }
                        } else {
                            self.draft
                                .redirect_folders
                                .retain(|folder| !folder.eq_ignore_ascii_case(&profile.path));
                        }
                    }
                    ui.vertical(|ui| {
                        ui.label(RichText::new(profile.label).size(13.0).color(TEXT));
                        ui.label(
                            RichText::new(format!("{} · {}", profile.size, profile.path))
                                .size(11.5)
                                .monospace()
                                .color(MUTED),
                        );
                    });
                });
                if profile.mbx {
                    ui.label(
                        RichText::new(
                            "MBX: cache may need rebuilding and can use substantial RAM capacity.",
                        )
                        .size(12.0)
                        .color(WARNING),
                    );
                }
            }
        });
        ui.add_space(14.0);
        self.browser_cache_setup(ui);
        ui.add_space(14.0);
        card(ui, |ui| {
            section_title(ui, "Important");
            ui.label(
                RichText::new(
                    "Applying a redirect deletes the original folder contents and creates no backup; removing or stopping the redirect recreates an empty folder. Changes made while redirected are volatile and are not copied back to disk. The watchdog retries busy folders; close programs using them to finish. Removing a redirect also deletes its RAM disk target after files are unlocked, reclaiming unused space. MemFs allocates 64 KiB units, so many tiny cache files use much more space than their logical sizes show. System folders and whole user profile folders are refused.",
                )
                .size(13.0)
                .color(MUTED),
            );
        });
        ui.add_space(14.0);
        if let Err(error) = &validation {
            egui::Frame::new()
                .fill(Color32::from_rgb(0x2a, 0x17, 0x17))
                .stroke(Stroke::new(1.0, Color32::from_rgb(0x7f, 0x1d, 0x1d)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new(error).size(13.0).color(ERROR));
                });
            ui.add_space(12.0);
        }
        ui.horizontal(|ui| {
            if primary_button(ui, !busy && validation.is_ok() && changed, "Save & apply").clicked() {
                save_clicked = true;
            }
            if secondary_button(ui, changed, "Discard changes").clicked() {
                discard_clicked = true;
            }
        });
        if busy {
            ui.add_space(8.0);
            ui.label(
                RichText::new("Waiting for the current background operation to finish before saving.")
                    .size(12.0)
                    .color(WARNING),
            );
        }
        if self.installed {
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    if folders_only {
                        "These folder-only changes apply live without stopping the RAM disk. Busy folders are retried by the watchdog."
                    } else {
                        "Folder-only changes apply live. Other settings changes stop and recreate the installed tasks; start the RAM disk again afterwards."
                    },
                )
                .size(12.0)
                .color(MUTED),
            );
        }
        if add_clicked {
            match win::pick_folder("Select a folder to place on the RAM disk") {
                Ok(Some(path)) => {
                    let result = (|| -> std::result::Result<Config, String> {
                        let mut candidate = self.draft.clone();
                        candidate.normalize();
                        let source = crate::redirects::validate_pick(&path, &candidate)?;
                        candidate.redirect_folders.push(source);
                        crate::redirects::validate_config(&candidate)?;
                        Ok(candidate)
                    })();
                    match result {
                        Ok(candidate) => {
                            self.draft = candidate;
                            self.notice = None;
                        }
                        Err(error) => self.notice = Some(Notice::error(error)),
                    }
                }
                Ok(None) => {}
                Err(error) => self.notice = Some(Notice::error(error.to_string())),
            }
        }
        if let Some(index) = remove {
            if index < self.draft.redirect_folders.len() {
                self.draft.redirect_folders.remove(index);
                self.notice = None;
            }
        }
        if save_clicked {
            self.save_settings();
        } else if discard_clicked {
            self.draft = self.saved.clone();
            self.notice = None;
        }
    }

    fn browser_cache_setup(&mut self, ui: &mut egui::Ui) {
        let mut toggle_firefox = false;
        let mut toggle_chromium = false;
        let mut apply_policies = false;
        let mut reset_policies = false;
        let setup = self.browser_setup;
        let states = self.browser_states.clone();
        let states_error = self.browser_states_error.clone();
        let cache_root = crate::browser_cache::cache_root(&self.saved);
        let mounted = self.mounted;
        card(ui, |ui| {
            section_title(ui, "Browser cache setup");
            ui.label(
                RichText::new(
                    "Configure browsers to keep their caches on the RAM disk without redirecting their profile folders.",
                )
                .size(12.5)
                .color(MUTED),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if secondary_button(ui, true, "Firefox / Tor guide").clicked() {
                    toggle_firefox = true;
                }
                if secondary_button(ui, true, "Chromium registry policies").clicked() {
                    toggle_chromium = true;
                }
            });
            match setup {
                BrowserSetup::Hidden => {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Choose a browser family to show its manual guide or registry setup.",
                        )
                        .size(12.0)
                        .color(MUTED),
                    );
                }
                BrowserSetup::Firefox => {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(
                            "Firefox-based browsers (Firefox, Tor): open about:config once and set:",
                        )
                        .size(13.0)
                        .strong()
                        .color(TEXT),
                    );
                    egui::Frame::new()
                        .fill(INPUT)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(RichText::new("about:config").monospace().size(12.5).color(ACCENT));
                            for line in crate::browser_cache::FIREFOX_ABOUT_CONFIG {
                                ui.label(RichText::new(line).monospace().size(12.5).color(TEXT));
                            }
                        });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(crate::browser_cache::FIREFOX_TOR_NOTE)
                            .size(12.0)
                            .color(MUTED),
                    );
                }
                BrowserSetup::Chromium => {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(format!(
                            "Chromium-based browsers: HKCU registry policies write caches under {cache_root}. Apply or reset the values below."
                        ))
                        .size(12.5)
                        .color(MUTED),
                    );
                    if states.is_empty() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(states_error.unwrap_or_else(|| {
                                "Cannot read the current Chromium policy state.".into()
                            }))
                            .size(12.0)
                            .color(ERROR),
                        );
                    }
                    for state in &states {
                        ui.add_space(6.0);
                        egui::Frame::new()
                            .fill(INPUT)
                            .stroke(Stroke::new(1.0, BORDER))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(state.name)
                                            .size(13.0)
                                            .strong()
                                            .color(TEXT),
                                    );
                                    let (status, color) = if state.is_configured() {
                                        ("Configured", SUCCESS)
                                    } else if state.is_default() {
                                        ("Not set", MUTED)
                                    } else {
                                        ("Custom", WARNING)
                                    };
                                    ui.label(RichText::new(status).size(11.5).color(color));
                                });
                                ui.label(
                                    RichText::new(format!("HKCU\\{}", state.policy_key))
                                        .monospace()
                                        .size(11.5)
                                        .color(MUTED),
                                );
                                let (dir, dir_color) = match state.disk_cache_dir.as_deref() {
                                    Some(dir) => (dir, TEXT),
                                    None => ("not set", MUTED),
                                };
                                ui.label(
                                    RichText::new(format!("DiskCacheDir = {dir}"))
                                        .monospace()
                                        .size(11.5)
                                        .color(dir_color),
                                );
                                let (size, size_color) = match state.disk_cache_size {
                                    Some(size) => (
                                        format!(
                                            "{} ({})",
                                            size,
                                            crate::watchdog::format_bytes(u64::from(size))
                                        ),
                                        TEXT,
                                    ),
                                    None => ("not set".into(), MUTED),
                                };
                                ui.label(
                                    RichText::new(format!("DiskCacheSize = {size}"))
                                        .monospace()
                                        .size(11.5)
                                        .color(size_color),
                                );
                                if !state.is_configured() {
                                    ui.label(
                                        RichText::new(format!(
                                            "Apply sets DiskCacheDir = {} and DiskCacheSize = {} ({})",
                                            state.expected_dir,
                                            crate::browser_cache::DISK_CACHE_SIZE_BYTES,
                                            crate::watchdog::format_bytes(u64::from(
                                                crate::browser_cache::DISK_CACHE_SIZE_BYTES
                                            ))
                                        ))
                                        .size(11.0)
                                        .color(MUTED),
                                    );
                                }
                            });
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if primary_button(ui, true, "Apply Chromium policies").clicked() {
                            apply_policies = true;
                        }
                        if secondary_button(ui, true, "Reset to defaults").clicked() {
                            reset_policies = true;
                        }
                    });
                    if !mounted {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "RAM disk is not mounted; cache folders will not be created until the drive exists.",
                            )
                            .size(11.5)
                            .color(WARNING),
                        );
                    }
                }
            }
        });
        if toggle_firefox {
            self.browser_setup = if self.browser_setup == BrowserSetup::Firefox {
                BrowserSetup::Hidden
            } else {
                BrowserSetup::Firefox
            };
        }
        if toggle_chromium {
            self.browser_setup = if self.browser_setup == BrowserSetup::Chromium {
                BrowserSetup::Hidden
            } else {
                BrowserSetup::Chromium
            };
            if self.browser_setup == BrowserSetup::Chromium {
                let _ = self.refresh_browser_states();
            }
        }
        if apply_policies {
            let result = crate::browser_cache::apply_chromium_policies(&self.saved);
            let reloaded = self.refresh_browser_states();
            self.notice = Some(match result {
                Err(error) => Notice::error(error),
                Ok(result) => match reloaded {
                    Err(error) => Notice::error(format!(
                        "Chromium policies were written, but reloading the current state failed: {error}"
                    )),
                    Ok(()) => {
                        let missing: Vec<&str> = self
                            .browser_states
                            .iter()
                            .filter(|state| !state.is_configured())
                            .map(|state| state.name)
                            .collect();
                        if missing.is_empty() {
                            Notice::success(if result.mounted {
                                format!(
                                    "Verified Chromium policies for {} browsers; cache folders created under {cache_root}.",
                                    result.browsers
                                )
                            } else {
                                format!(
                                    "Verified Chromium policies for {} browsers. RAM disk is not mounted, so cache folders were not created yet.",
                                    result.browsers
                                )
                            })
                        } else {
                            Notice::error(format!(
                                "Chromium policies were written, but verification failed for: {}.",
                                missing.join(", ")
                            ))
                        }
                    }
                },
            });
        }
        if reset_policies {
            let result = crate::browser_cache::reset_chromium_policies();
            let reloaded = self.refresh_browser_states();
            self.notice = Some(match result {
                Err(error) => Notice::error(error),
                Ok(result) => match reloaded {
                    Err(error) => Notice::error(format!(
                        "Chromium policy values were removed, but reloading the current state failed: {error}"
                    )),
                    Ok(()) => {
                        let remaining: Vec<&str> = self
                            .browser_states
                            .iter()
                            .filter(|state| !state.is_default())
                            .map(|state| state.name)
                            .collect();
                        if remaining.is_empty() {
                            Notice::success(format!(
                                "Verified Chromium policy values reset to defaults ({} values removed across {} browsers).",
                                result.values_removed, result.browsers
                            ))
                        } else {
                            Notice::error(format!(
                                "Chromium policy values were removed, but policy values remain for: {}.",
                                remaining.join(", ")
                            ))
                        }
                    }
                },
            });
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        self.header(
            ui,
            "Settings",
            "Configure the mount, memory budget, startup and fallback message.",
        );
        let mut normalized = self.draft.clone();
        normalized.normalize();
        let validation = normalized.validate();
        let changed = normalized != self.saved;
        let busy = self.busy();
        let mut save_clicked = false;
        let mut discard_clicked = false;
        card(ui, |ui| {
            section_title(ui, "Mount");
            ui.horizontal(|ui| {
                field_label(ui, "Drive letter");
                egui::ComboBox::from_id_salt("drive-letter")
                    .selected_text(format!("{}:", self.draft.drive_letter))
                    .width(86.0)
                    .show_ui(ui, |ui| {
                        for letter in 'A'..='Z' {
                            if Some(letter) == self.system_drive {
                                continue;
                            }
                            ui.selectable_value(
                                &mut self.draft.drive_letter,
                                letter,
                                format!("{letter}:"),
                            );
                        }
                    });
            });
            if Some(self.draft.drive_letter) == self.system_drive {
                ui.label(
                    RichText::new("The Windows system drive cannot be selected.")
                        .size(12.0)
                        .color(WARNING),
                );
            }
            ui.label(
                RichText::new(format!(
                    "Mount target: {}  ->  {}",
                    normalized.mount_point(),
                    normalized.root()
                ))
                .monospace()
                .size(12.0)
                .color(MUTED),
            );
            ui.add_space(12.0);
            field_label(ui, "Temp folder inside the RAM disk");
            ui.add(
                egui::TextEdit::singleline(&mut self.draft.temp_folder)
                    .desired_width(f32::INFINITY)
                    .hint_text("Temp")
                    .margin(Margin::same(10)),
            );
            ui.label(
                RichText::new(format!("Full path: {}", normalized.temp_dir()))
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add_space(12.0);
            field_label(ui, "RAM limit");
            ui.add(
                egui::Slider::new(&mut self.draft.ram_gib, MIN_RAM_GIB..=MAX_RAM_GIB)
                    .suffix(" GiB"),
            );
            ui.label(
                RichText::new("Upper bound for files stored on the RAM disk.")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add_space(12.0);
            ui.checkbox(
                &mut self.draft.autostart,
                RichText::new("Start automatically when Windows starts").size(14.0).color(TEXT),
            );
            ui.checkbox(
                &mut self.draft.statistics_csv,
                RichText::new("Save session summaries to debug CSV on manual Stop").size(14.0).color(TEXT),
            );
            ui.label(
                RichText::new("Session CSV is written by the elevated stop task; this app does not write it.")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add_space(14.0);
            field_label(ui, "Extra fallback message (optional)");
            ui.add(
                egui::TextEdit::multiline(&mut self.draft.fallback_message)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text("Shown after the standard fallback notice")
                    .margin(Margin::same(10)),
            );
            ui.label(
                RichText::new(format!(
                    "{}/{} characters",
                    self.draft.fallback_message.chars().count(),
                    MAX_FALLBACK_MESSAGE
                ))
                .size(11.5)
                .color(MUTED),
            );
        });
        ui.add_space(14.0);
        if let Err(error) = &validation {
            egui::Frame::new()
                .fill(Color32::from_rgb(0x2a, 0x17, 0x17))
                .stroke(Stroke::new(1.0, Color32::from_rgb(0x7f, 0x1d, 0x1d)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new(error).size(13.0).color(ERROR));
                });
            ui.add_space(12.0);
        }
        ui.horizontal(|ui| {
            if primary_button(ui, !busy && validation.is_ok() && changed, "Save & apply").clicked() {
                save_clicked = true;
            }
            if secondary_button(ui, changed, "Discard changes").clicked() {
                discard_clicked = true;
            }
        });
        if busy {
            ui.add_space(8.0);
            ui.label(
                RichText::new("Waiting for the current background operation to finish before saving.")
                    .size(12.0)
                    .color(WARNING),
            );
        }
        if self.installed {
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Folder-only changes apply live. Other settings changes stop and recreate the installed tasks; start the RAM disk again afterwards.",
                )
                .size(12.0)
                .color(MUTED),
            );
        }
        if save_clicked {
            self.save_settings();
        } else if discard_clicked {
            self.draft = self.saved.clone();
            self.notice = None;
        }
    }

    fn setup(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "Setup", "Dependencies and Windows task integration.");
        let busy = self.busy();
        let status_checking = self.status_rx.is_some();
        let deps_checking = self.deps_rx.is_some();
        let actions_safe = !busy && self.status_known && !self.present;
        let winfsp_job = match self.job.as_ref().map(|job| job.kind) {
            Some(JobKind::WinFspInstall) => Some(true),
            Some(JobKind::WinFspUninstall) => Some(false),
            _ => None,
        };
        let winfsp_pending = if let Some(install) = winfsp_job {
            Some(if install { "Installing..." } else { "Removing..." })
        } else if deps_checking {
            Some("Checking...")
        } else {
            None
        };
        let uninstall_winfsp_enabled = actions_safe
            && self.winfsp_check.is_ok()
            && !self.installed
            && !self.tasks;
        let installed = self.installed;
        let present = self.present;
        let tasks = self.tasks;
        let mut install_clicked = false;
        let mut uninstall_clicked = false;
        let mut pick_backend = false;
        let mut winfsp_action: Option<bool> = None;
        card(ui, |ui| {
            section_title(ui, "Dependencies");
            ui.label(
                RichText::new(
                    "RAMDisk uses WinFsp Core and WinFsp-MemFs-Extended. Install WinFsp and select the verified memefs-x64.exe; RAMDisk copies it into the protected runtime folder inside the application folder.",
                )
                .size(13.0)
                .color(MUTED),
            );
            ui.add_space(10.0);
            dependency_row(
                ui,
                actions_safe,
                "WinFsp Core 2.2.26323.0",
                winfsp_pending,
                &self.winfsp_check,
                "Missing or mismatch",
                ERROR,
                |ui| {
                    ui.set_min_width(220.0);
                    ui.set_max_width(240.0);
                    if menu_item(ui, actions_safe, "Install WinFsp...") {
                        winfsp_action = Some(true);
                        ui.close();
                    }
                    if menu_item(ui, uninstall_winfsp_enabled, "Uninstall WinFsp...") {
                        winfsp_action = Some(false);
                        ui.close();
                    }
                    if installed || present || tasks {
                        ui.label(
                            RichText::new(
                                "Remove RAMDisk tasks and stop the drive before uninstalling WinFsp.",
                            )
                            .size(11.0)
                            .color(WARNING),
                        );
                    }
                    ui.label(
                        RichText::new(
                            "WinFsp is a shared system driver; removing it affects other applications.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                },
            );
            dependency_row(
                ui,
                actions_safe,
                "MemFs Extended v3.5",
                deps_checking.then_some("Checking..."),
                &self.memfs_check,
                "Missing",
                WARNING,
                |ui| {
                    ui.set_min_width(220.0);
                    ui.set_max_width(240.0);
                    if menu_item(ui, actions_safe, "Browse...") {
                        pick_backend = true;
                        ui.close();
                    }
                    ui.label(
                        RichText::new(
                            "RAMDisk copies the selected executable into its protected runtime folder.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                },
            );
            if !actions_safe {
                ui.label(
                    RichText::new(if self.present {
                        "Stop the RAM disk and wait for the drive to disappear before changing dependencies."
                    } else {
                        "Dependency actions are unavailable until status checks and background operations finish."
                    })
                    .size(12.0)
                    .color(WARNING),
                );
            }
            if !deps_checking && winfsp_job.is_none() {
                ui.add_space(8.0);
                if self.memfs_check.is_err() {
                    ui.label(
                        RichText::new("Select memefs-x64.exe using ... -> Browse.")
                            .size(12.0)
                            .color(WARNING),
                    );
                }
                if let Err(error) = &self.winfsp_check {
                    ui.label(RichText::new(error).size(11.5).color(ERROR));
                }
            }
        });
        ui.add_space(14.0);
        let app_dir = tasks::install_dir()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "Unavailable".into());
        let runtime_dir = tasks::runtime_dir()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "Unavailable".into());
        card(ui, |ui| {
            section_title(ui, "Installation");
            ui.horizontal(|ui| {
                ui.label(RichText::new("Status").size(13.0).color(MUTED));
                let (label, color) = if status_checking {
                    ("Checking...", ACCENT)
                } else if self.installed {
                    ("Installed", SUCCESS)
                } else if self.needs_repair {
                    ("Needs repair", WARNING)
                } else {
                    ("Not installed", MUTED)
                };
                pill(ui, label, color);
            });
            ui.label(
                RichText::new(format!("Install directory: {app_dir}"))
                    .size(12.0)
                    .color(MUTED),
            );
            ui.label(
                RichText::new(format!("Runtime folder: {runtime_dir}"))
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add_space(10.0);
            if self.installed {
                ui.label(
                    RichText::new(
                        "The controller and verified backend are stored in the protected runtime folder, with the mount and watchdog tasks registered. Uninstalling removes the tasks, restores original TEMP and TMP, and leaves runtime files on disk.",
                    )
                    .size(13.0)
                    .color(MUTED),
                );
                ui.add_space(12.0);
                if danger_button(ui, !busy, "Uninstall tasks").clicked() {
                    uninstall_clicked = true;
                }
            } else {
                if self.needs_repair {
                    ui.label(
                        RichText::new(
                            "A previous installation is incomplete or needs repair. Managed files are validated and restored automatically.",
                        )
                        .size(12.0)
                        .color(WARNING),
                    );
                    ui.add_space(8.0);
                }
                ui.label(
                    RichText::new(
                        "Installing copies the controller and verified backend into the protected runtime folder inside the application folder, registers the mount and watchdog tasks, and starts the RAM disk. Interrupted installations are repaired automatically.",
                    )
                    .size(13.0)
                    .color(MUTED),
                );
                ui.add_space(12.0);
                let can_install = actions_safe
                    && self.dependencies_ready()
                    && !self.backend.trim().is_empty();
                let action = if self.needs_repair {
                    "Repair RAMDisk"
                } else {
                    "Install RAMDisk"
                };
                if primary_button(ui, can_install, action).clicked() {
                    install_clicked = true;
                }
                if busy {
                    ui.label(
                        RichText::new(if let Some(job) = &self.job {
                            job.kind.status()
                        } else {
                            "Waiting for status and dependency checks to finish."
                        })
                        .size(12.0)
                        .color(WARNING),
                    );
                } else if !self.dependencies_ready() {
                    ui.label(
                        RichText::new("Resolve both dependency checks before installing.")
                            .size(12.0)
                            .color(WARNING),
                    );
                }
            }
        });
        ui.add_space(14.0);
        self.update_section(ui);
        if pick_backend {
            match win::pick_backend() {
                Ok(Some(path)) => {
                    self.backend = path;
                    self.check_dependencies_async();
                }
                Ok(None) => {}
                Err(error) => {
                    self.notice = Some(Notice::error(error.to_string()));
                }
            }
        }
        match winfsp_action {
            Some(true) => self.run_winfsp_action(true),
            Some(false) => self.confirm = Some(Confirm::WinFspUninstall),
            None => {}
        }
        if install_clicked {
            self.install();
        }
        if uninstall_clicked {
            self.confirm = Some(Confirm::Uninstall);
        }
    }

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm else {
            return;
        };
        if matches!(confirm, Confirm::WinFspUninstall)
            && (self.busy() || !self.status_known || self.present)
        {
            self.confirm = None;
            return;
        }
        let (title, message, action): (&str, String, &str) = match confirm {
            Confirm::Stop => (
                "Stop RAM disk?",
                "Stopping unmounts the drive and discards every file stored there. The watchdog restores your original TEMP and TMP settings. Continue?".into(),
                "Stop",
            ),
            Confirm::Uninstall => (
                "Uninstall tasks?",
                "This removes the RAMDisk tasks, unmounts the drive if needed, and restores your original TEMP and TMP settings. Runtime files remain in the protected application folder.".into(),
                "Uninstall",
            ),
            Confirm::WinFspUninstall => (
                "Uninstall WinFsp?",
                "WinFsp is a shared system driver. Uninstalling removes it for every application on this PC. Remove RAMDisk tasks and stop the mounted drive first. Continue?".into(),
                "Uninstall WinFsp",
            ),
            Confirm::Update => {
                let version = match &self.update_check {
                    UpdateCheck::Available(version) => version.clone(),
                    _ => "latest".into(),
                };
                (
                    "Install update?",
                    format!(
                        "RAMDisk will close, stop any active RAM disk tasks safely, install v{version} after checksum verification, restart tasks that were running, and reopen the app.{}\n\nContinue?",
                        if self.mounted {
                            "\n\nThe RAM disk will be stopped; files stored only on the drive are lost."
                        } else {
                            ""
                        }
                    ),
                    "Update",
                )
            }
        };
        let enabled = !self.busy();
        let mut choice: Option<Confirm> = None;
        let mut cancel = false;
        let mut open = true;
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(RichText::new(message).size(13.0).color(TEXT));
                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let clicked = if matches!(confirm, Confirm::Update) {
                        primary_button(ui, enabled, action).clicked()
                    } else {
                        danger_button(ui, enabled, action).clicked()
                    };
                    if clicked {
                        choice = Some(confirm);
                    }
                    if secondary_button(ui, true, "Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel || !open {
            self.confirm = None;
        }
        if let Some(confirm) = choice {
            self.confirm = None;
            self.run_confirm(confirm);
        }
    }

    fn page_ui(&mut self, ui: &mut egui::Ui) {
        match self.page {
            Page::Overview => self.overview(ui),
            Page::Folders => self.folders(ui),
            Page::Settings => self.settings(ui),
            Page::Setup => self.setup(ui),
        }
    }

    fn update_modal(&self, ctx: &egui::Context) {
        if !self.updating {
            return;
        }
        let progress = self.update_progress.as_ref();
        let percent = progress
            .map(|progress| progress.percent.min(100) as f32 / 100.0)
            .unwrap_or(0.0);
        let title = match progress {
            Some(progress) => format!("Updating RAMDisk to v{}", progress.version),
            None => "Updating RAMDisk".into(),
        };
        let message = progress
            .map(|progress| progress.message.as_str())
            .unwrap_or("Waiting for administrator approval and preparing update...");
        egui::Modal::new(egui::Id::unique("update-progress"))
            .backdrop_color(Color32::from_black_alpha(190))
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(RichText::new(title).size(18.0).strong().color(TEXT));
                ui.add_space(10.0);
                ui.label(RichText::new(message).size(13.0).color(ACCENT));
                ui.add_space(12.0);
                ui.add(
                    egui::ProgressBar::new(percent)
                        .desired_height(18.0)
                        .show_percentage(),
                );
                ui.add_space(10.0);
                if progress.is_none() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new("Waiting for the elevated updater...")
                                .size(12.0)
                                .color(MUTED),
                        );
                    });
                }
                ui.label(
                    RichText::new(
                        "All controls are locked while the update runs. RAMDisk will reopen automatically.",
                    )
                    .size(12.0)
                    .color(MUTED),
                );
            });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background();
        if !self.mounted {
            self.session = None;
        }
        if self.page == Page::Overview && self.mounted {
            self.refresh_session_async();
        } else if let Some(enabled) = &self.session_refresh_enabled {
            enabled.store(false, Ordering::Relaxed);
        }
        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.close_for_update {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if self.update_close_at.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        egui::Panel::left("sidebar")
            .exact_size(232.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(SIDEBAR)
                    .inner_margin(Margin::symmetric(16, 22)),
            )
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(30, 26)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        self.page_ui(ui);
                        ui.add_space(24.0);
                    });
            });
        self.confirm_modal(&ctx);
        self.update_modal(&ctx);
    }
}

pub fn run() -> Result<()> {
    let Some(instance) = crate::instance::acquire()? else {
        return Ok(());
    };
    let logo = logo_image();
    let icon = egui::IconData {
        rgba: logo.into_raw(),
        width: 256,
        height: 256,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RAMDisk")
            .with_inner_size([1080.0, 720.0])
            .with_min_inner_size([880.0, 600.0])
            .with_icon(icon),
        ..Default::default()
    };
    let result = eframe::run_native(
        "RAMDisk",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
    .map_err(|error| format!("GUI startup failed: {error}").into());
    drop(instance);
    result
}

fn configure_style(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.faint_bg_color = PANEL;
    visuals.extreme_bg_color = INPUT;
    visuals.text_edit_bg_color = Some(INPUT);
    visuals.weak_text_color = Some(MUTED);
    visuals.hyperlink_color = ACCENT;
    visuals.error_fg_color = ERROR;
    visuals.warn_fg_color = WARNING;
    visuals.window_corner_radius = CornerRadius::same(12);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = PANEL;
    widgets.noninteractive.weak_bg_fill = PANEL;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.noninteractive.corner_radius = CornerRadius::same(6);
    for widget in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.weak_bg_fill = WIDGET;
        widget.bg_fill = INPUT;
        widget.bg_stroke = Stroke::new(1.0, BORDER);
        widget.fg_stroke = Stroke::new(1.0, TEXT);
        widget.corner_radius = CornerRadius::same(8);
    }
    widgets.hovered.weak_bg_fill = HOVER;
    widgets.hovered.bg_fill = HOVER;
    widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x44, 0x44, 0x4d));
    widgets.active.weak_bg_fill = HOVER;
    widgets.active.bg_fill = HOVER;
    widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    widgets.open.weak_bg_fill = HOVER;
    widgets.open.bg_fill = HOVER;
    ctx.all_styles_mut(move |style| {
        style.visuals = visuals.clone();
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 7.0);
        style.spacing.interact_size = Vec2::new(40.0, 30.0);
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(22.0));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.5));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(12.5));
    });
}

fn read_status(config: &Config) -> Status {
    let tasks = tasks::tasks_exist().unwrap_or(false);
    let runtime_present = tasks::runtime_present();
    let runtime_ready = tasks::runtime_ready();
    let present = Path::new(&config.root()).try_exists();
    let status_known = present.is_ok();
    let present = present.unwrap_or(false);
    Status {
        installed: tasks && runtime_ready,
        tasks,
        needs_repair: tasks || (runtime_present && !runtime_ready),
        present,
        mounted: present && Path::new(&config.ready_file()).is_file(),
        status_known,
        admin: win::is_admin(),
    }
}

fn read_dependencies(backend: &str) -> DependencyStatus {
    let path = PathBuf::from(backend.trim());
    let memfs = if path.as_os_str().is_empty() {
        Err("Select memefs-x64.exe using ... -> Browse.".into())
    } else {
        dependencies::memfs_status(&path)
    };
    DependencyStatus {
        memfs,
        winfsp: dependencies::winfsp_status(),
    }
}

pub(crate) fn wait_for(config: &Config, want_mounted: bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let present = Path::new(&config.root()).exists();
        let mounted = present && Path::new(&config.ready_file()).is_file();
        let state = if want_mounted { mounted } else { !present };
        if state {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, add)
        .inner
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: &str, hint: &str) {
    card(ui, |ui| {
        ui.set_min_height(72.0);
        field_label(ui, label);
        ui.label(RichText::new(value).size(19.0).strong().color(TEXT));
        ui.label(RichText::new(hint).size(11.5).color(MUTED));
    });
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(16.0).strong().color(TEXT));
    ui.add_space(2.0);
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(MUTED));
}

fn logo_image() -> image::RgbaImage {
    image::load_from_memory(include_bytes!("../assets/logo.png"))
        .expect("embedded RAMDisk logo is valid PNG")
        .to_rgba8()
}

fn paint_logo(painter: &egui::Painter, rect: egui::Rect) {
    let scale = rect.width() / 64.0;
    let map = |x: f32, y: f32| rect.min + Vec2::new(x * scale, y * scale);
    painter.rect_filled(
        rect,
        CornerRadius::same((15.0 * scale).round() as u8),
        ACCENT,
    );
    let width = 8.0 * scale;
    let stroke = Stroke::new(width, ON_ACCENT);
    let mut points = vec![map(20.0, 18.0), map(34.0, 18.0)];
    for step in 1..=20 {
        let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * step as f32 / 20.0;
        points.push(map(34.0 + 9.0 * angle.cos(), 27.0 + 9.0 * angle.sin()));
    }
    points.push(map(20.0, 36.0));
    for line in [vec![map(20.0, 18.0), map(20.0, 46.0)], vec![map(32.0, 36.0), map(44.0, 47.0)]] {
        for pair in line.windows(2) {
            painter.line_segment([pair[0], pair[1]], stroke);
        }
        for point in line {
            painter.circle_filled(point, width / 2.0, ON_ACCENT);
        }
    }
    for pair in points.windows(2) {
        painter.line_segment([pair[0], pair[1]], stroke);
    }
    for point in points {
        painter.circle_filled(point, width / 2.0, ON_ACCENT);
    }
}

fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

fn pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(WIDGET)
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).strong().color(color));
        });
}

fn notice_banner(ui: &mut egui::Ui, notice: &Notice) {
    let (fg, bg, border) = match notice.kind {
        NoticeKind::Info => (
            ACCENT,
            Color32::from_rgb(0x27, 0x20, 0x1a),
            Color32::from_rgb(0x5b, 0x3d, 0x27),
        ),
        NoticeKind::Success => (
            SUCCESS,
            Color32::from_rgb(0x16, 0x28, 0x1e),
            Color32::from_rgb(0x2c, 0x5d, 0x40),
        ),
        NoticeKind::Error => (
            ERROR,
            Color32::from_rgb(0x2a, 0x17, 0x17),
            Color32::from_rgb(0x7f, 0x1d, 0x1d),
        ),
    };
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(11))
        .show(ui, |ui| {
            ui.label(RichText::new(&notice.text).size(13.0).color(fg));
        });
}

fn dependency_row(
    ui: &mut egui::Ui,
    menu_enabled: bool,
    name: &str,
    pending: Option<&str>,
    result: &std::result::Result<(), String>,
    missing_label: &str,
    missing_color: Color32,
    menu: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(13.0).color(TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(menu_enabled, |ui| {
                ui.menu_button(RichText::new("...").size(14.0).color(TEXT), menu);
            });
            if let Some(label) = pending {
                pill(ui, label, ACCENT);
            } else {
                match result {
                    Ok(()) => pill(ui, "Ready", SUCCESS),
                    Err(_) => pill(ui, missing_label, missing_color),
                }
            }
        });
    });
}

fn menu_item(ui: &mut egui::Ui, enabled: bool, label: &str) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT))
            .min_size(Vec2::new(220.0, 28.0)),
    )
    .clicked()
}

fn primary_button(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(13.5).strong().color(ON_ACCENT))
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(8)
            .min_size(Vec2::new(96.0, 34.0)),
    )
}

fn secondary_button(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(13.5).color(TEXT))
            .fill(WIDGET)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(8)
            .min_size(Vec2::new(96.0, 34.0)),
    )
}

fn danger_button(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(13.5).strong().color(ERROR))
            .fill(Color32::from_rgb(0x36, 0x1c, 0x1c))
            .stroke(Stroke::new(1.0, Color32::from_rgb(0x7f, 0x1d, 0x1d)))
            .corner_radius(8)
            .min_size(Vec2::new(96.0, 34.0)),
    )
}

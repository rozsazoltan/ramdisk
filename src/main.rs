#![cfg_attr(not(windows), allow(dead_code))]
#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod mount;
#[cfg(windows)]
mod statistics;
#[cfg(windows)]
mod write_counter;
#[cfg(windows)]
mod watchdog;
#[cfg(windows)]
mod user_temp;
#[cfg(windows)]
mod tasks;
#[cfg(windows)]
mod dependencies;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod runtime;
#[cfg(windows)]
mod redirects;
#[cfg(windows)]
mod redirect_state;
#[cfg(windows)]
mod profiles;
#[cfg(windows)]
mod browser_cache;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod tray_ui;
#[cfg(windows)]
mod update;
#[cfg(windows)]
mod instance;

#[cfg(windows)]
fn main() {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    let helper = args.first().is_some_and(|arg| arg == "--gui-helper");
    if helper {
        args.remove(0);
        let expected = match args.first().cloned() {
            Some(sid) => sid,
            None => {
                windows::message_box("RAMDisk operation failed", "Elevated helper identity missing.");
                std::process::exit(1);
            }
        };
        if let Err(error) = windows::verify_elevated_user(&expected) {
            windows::message_box("RAMDisk operation failed", &error.to_string());
            std::process::exit(1);
        }
        args.remove(0);
    } else if !args.is_empty()
        && !matches!(args[0].as_str(), "gui" | "auto-update" | "update-install")
    {
        windows::attach_console();
    }
    if let Err(error) = run(args) {
        if helper {
            windows::message_box("RAMDisk operation failed", &error.to_string());
        } else {
            eprintln!("ramdisk: {error}");
        }
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn run(args: Vec<String>) -> windows::Result<()> {
    use ramdisk::cli::{parse, Command};
    match parse(&args) {
        Ok(Command::Gui) => {
            if let Err(error) = gui::run() {
                windows::message_box("RAMDisk", &format!("RAMDisk could not start: {error}"));
            }
        }
        Ok(Command::Version) => println!("ramdisk {}", env!("CARGO_PKG_VERSION")),
        Ok(Command::Dependencies(path)) => dependencies::check(path.as_deref())?,
        Ok(Command::Config) => settings::print()?,
        Ok(Command::Apply(path)) => settings::apply_file(&path)?,
        Ok(Command::Install(path)) => {
            let backend = match path {
                Some(path) => path,
                None => dependencies::default_backend()?,
            };
            tasks::install(&backend)?;
        }
        Ok(Command::Mount(sid)) => mount::run(&sid)?,
        Ok(Command::Watch) => watchdog::run()?,
        Ok(Command::Probe) => watchdog::probe()?,
        Ok(Command::Restore) => watchdog::restore()?,
        Ok(Command::Status) => tasks::status()?,
        Ok(Command::Start) => tasks::start()?,
        Ok(Command::Stop) => tasks::stop()?,
        Ok(Command::Uninstall) => tasks::uninstall()?,
        Ok(Command::AutoUpdate) => update::auto_update_task()?,
        Ok(Command::UpdatePrepare(args)) => update::prepare_gui_update(&args)?,
        Ok(Command::UpdateInstall(args)) => update::install_update_worker(&args)?,
        Ok(Command::Help) => help(),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[cfg(windows)]
fn help() {
    println!("ramdisk {}\n  gui\n  dependencies [memefs-exe]\n  config\n  apply <config.json>\n  install [memefs-exe]\n  status\n  start\n  stop\n  restore\n  uninstall\n  --version", env!("CARGO_PKG_VERSION"));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
    std::process::exit(1);
}

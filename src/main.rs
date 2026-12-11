#![cfg_attr(not(windows), allow(dead_code))]
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod mount;
#[cfg(windows)]
mod watchdog;
#[cfg(windows)]
mod user_temp;
#[cfg(windows)]
mod tasks;
#[cfg(windows)]
mod dependencies;

#[cfg(windows)]
fn main() {
    if let Err(error) = run() {
        eprintln!("ramdisk: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn run() -> windows::Result<()> {
    use std::{env, path::PathBuf};
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "--version" => println!("ramdisk {}", env!("CARGO_PKG_VERSION")),
        [cmd] if cmd == "dependencies" => dependencies::check(None)?,
        [cmd, backend] if cmd == "dependencies" => dependencies::check(Some(&PathBuf::from(backend)))?,
        [cmd] if cmd == "install" => tasks::install(&PathBuf::from(r"D:\program\memefs\memefs-x64.exe"))?,
        [cmd, backend] if cmd == "install" => tasks::install(&PathBuf::from(backend))?,
        [cmd, sid] if cmd == "mount" => mount::run(sid)?,
        [cmd] if cmd == "watch" => watchdog::run()?,
        [cmd] if cmd == "probe" => watchdog::probe()?,
        [cmd] if cmd == "restore" => watchdog::restore()?,
        [cmd] if cmd == "status" => tasks::status()?,
        [cmd] if cmd == "start" => tasks::start()?,
        [cmd] if cmd == "stop" => tasks::stop()?,
        [cmd] if cmd == "uninstall" => tasks::uninstall()?,
        [] => help(),
        [cmd] if cmd == "--help" => help(),
        _ => return Err("Unknown command; use --help".into()),
    }
    Ok(())
}

#[cfg(windows)]
fn help() {
    println!("ramdisk {}\n  dependencies [memefs-exe]\n  install [memefs-exe]\n  status\n  start\n  stop\n  restore\n  uninstall\n  --version", env!("CARGO_PKG_VERSION"));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
    std::process::exit(1);
}

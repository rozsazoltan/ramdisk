use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Gui,
    Help,
    Version,
    Dependencies(Option<PathBuf>),
    Config,
    Apply(PathBuf),
    Install(Option<PathBuf>),
    Mount(String),
    Watch,
    Probe,
    Restore,
    Status,
    Start,
    Stop,
    Uninstall,
    AutoUpdate,
    UpdatePrepare(Vec<String>),
    UpdateInstall(Vec<String>),
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    match args {
        [] => Ok(Command::Gui),
        [cmd] if cmd == "gui" => Ok(Command::Gui),
        [cmd] if cmd == "--help" => Ok(Command::Help),
        [cmd] if cmd == "--version" => Ok(Command::Version),
        [cmd] if cmd == "dependencies" => Ok(Command::Dependencies(None)),
        [cmd, backend] if cmd == "dependencies" => {
            Ok(Command::Dependencies(Some(PathBuf::from(backend))))
        }
        [cmd] if cmd == "config" => Ok(Command::Config),
        [cmd, path] if cmd == "apply" => Ok(Command::Apply(PathBuf::from(path))),
        [cmd] if cmd == "install" => Ok(Command::Install(None)),
        [cmd, backend] if cmd == "install" => Ok(Command::Install(Some(PathBuf::from(backend)))),
        [cmd, sid] if cmd == "mount" => Ok(Command::Mount(sid.clone())),
        [cmd] if cmd == "watch" => Ok(Command::Watch),
        [cmd] if cmd == "probe" => Ok(Command::Probe),
        [cmd] if cmd == "restore" => Ok(Command::Restore),
        [cmd] if cmd == "status" => Ok(Command::Status),
        [cmd] if cmd == "start" => Ok(Command::Start),
        [cmd] if cmd == "stop" => Ok(Command::Stop),
        [cmd] if cmd == "uninstall" => Ok(Command::Uninstall),
        [cmd] if cmd == "auto-update" => Ok(Command::AutoUpdate),
        [cmd, rest @ ..] if cmd == "update-prepare" => Ok(Command::UpdatePrepare(rest.to_vec())),
        [cmd, rest @ ..] if cmd == "update-install" => Ok(Command::UpdateInstall(rest.to_vec())),
        _ => Err("Unknown command; use --help".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn parses_every_command() {
        assert_eq!(parse(&args(&[])), Ok(Command::Gui));
        assert_eq!(parse(&args(&["gui"])), Ok(Command::Gui));
        assert_eq!(parse(&args(&["--help"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["--version"])), Ok(Command::Version));
        assert_eq!(
            parse(&args(&["dependencies"])),
            Ok(Command::Dependencies(None))
        );
        assert_eq!(
            parse(&args(&["dependencies", "memefs.exe"])),
            Ok(Command::Dependencies(Some(PathBuf::from("memefs.exe"))))
        );
        assert_eq!(parse(&args(&["config"])), Ok(Command::Config));
        assert_eq!(
            parse(&args(&["apply", "settings.json"])),
            Ok(Command::Apply(PathBuf::from("settings.json")))
        );
        assert_eq!(parse(&args(&["install"])), Ok(Command::Install(None)));
        assert_eq!(
            parse(&args(&["install", "memefs.exe"])),
            Ok(Command::Install(Some(PathBuf::from("memefs.exe"))))
        );
        assert_eq!(
            parse(&args(&["mount", "S-1-5-21-1"])),
            Ok(Command::Mount("S-1-5-21-1".into()))
        );
        for (arg, command) in [
            ("watch", Command::Watch),
            ("probe", Command::Probe),
            ("restore", Command::Restore),
            ("status", Command::Status),
            ("start", Command::Start),
            ("stop", Command::Stop),
            ("uninstall", Command::Uninstall),
            ("auto-update", Command::AutoUpdate),
        ] {
            assert_eq!(parse(&args(&[arg])), Ok(command));
        }
    }

    #[test]
    fn rejects_unknown_and_extra_arguments() {
        assert!(parse(&args(&["unknown"])).is_err());
        assert!(parse(&args(&["status", "extra"])).is_err());
        assert!(parse(&args(&["mount"])).is_err());
        assert!(parse(&args(&["install", "one", "two"])).is_err());
    }

    #[test]
    fn parses_internal_update_commands() {
        assert_eq!(
            parse(&args(&["update-prepare", "--version", "2026.12.13"])),
            Ok(Command::UpdatePrepare(vec!["--version".into(), "2026.12.13".into()]))
        );
        assert_eq!(
            parse(&args(&["update-install", "--mode", "gui"])),
            Ok(Command::UpdateInstall(vec!["--mode".into(), "gui".into()]))
        );
    }
}

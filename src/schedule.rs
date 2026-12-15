use std::path::Path;

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn task_xml(exe: &Path, sid: &str, mount: bool, autostart: bool) -> String {
    let sid = xml(sid);
    let enabled = if autostart { "true" } else { "false" };
    let trigger = if mount {
        format!("<BootTrigger><Enabled>{enabled}</Enabled></BootTrigger>")
    } else {
        format!("<LogonTrigger><Enabled>{enabled}</Enabled><UserId>{sid}</UserId></LogonTrigger>")
    };
    let principal = if mount {
        "<UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel>".into()
    } else {
        format!("<UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel>")
    };
    let arguments = if mount {
        format!("mount {sid}")
    } else {
        "watch".into()
    };
    let working_directory = exe.parent().unwrap_or_else(|| Path::new(""));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>{trigger}</Triggers>
  <Principals><Principal id="Owner">{principal}</Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Owner"><Exec><Command>{}</Command><Arguments>{arguments}</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>
</Task>"#,
        xml(&exe.to_string_lossy()),
        xml(&working_directory.to_string_lossy())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_task_runs_as_system_and_mounts_the_user() {
        let xml = task_xml(
            Path::new(r"C:\Program Files\RAMDisk\ramdisk.exe"),
            "S-1-5-21-1",
            true,
            true,
        );
        assert!(xml.contains("<BootTrigger><Enabled>true</Enabled></BootTrigger>"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        assert!(xml.contains("<Arguments>mount S-1-5-21-1</Arguments>"));
    }

    #[test]
    fn logon_task_runs_as_the_interactive_user() {
        let xml = task_xml(
            Path::new(r"C:\Program Files\RAMDisk\ramdisk.exe"),
            "S-1-5-21-1",
            false,
            false,
        );
        assert!(xml.contains(
            "<LogonTrigger><Enabled>false</Enabled><UserId>S-1-5-21-1</UserId></LogonTrigger>"
        ));
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(xml.contains("<Arguments>watch</Arguments>"));
    }

    #[test]
    fn can_disable_autostart_without_disabling_manual_start() {
        let xml = task_xml(Path::new(r"C:\RAMDisk\ramdisk.exe"), "S-1-5-21-1", true, false);
        assert!(xml.contains("<BootTrigger><Enabled>false</Enabled></BootTrigger>"));
        assert!(!xml.contains("<MultipleInstancesPolicy>Disabled</MultipleInstancesPolicy>"));
    }

    #[test]
    fn escapes_paths_in_xml() {
        let xml = task_xml(Path::new(r"C:\A&B\<RAM>\ramdisk.exe"), "S-1-5-21-1", true, true);
        assert!(xml.contains(r"C:\A&amp;B\&lt;RAM&gt;\ramdisk.exe"));
        assert!(!xml.contains("<RAM>"));
    }

    #[test]
    fn escapes_sid_and_tolerates_a_missing_parent() {
        let xml = task_xml(Path::new(""), "S-1-<script>", true, true);
        assert!(xml.contains("<Arguments>mount S-1-&lt;script&gt;</Arguments>"));
        assert!(xml.contains("<WorkingDirectory></WorkingDirectory>"));
    }
}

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

pub fn next_daily_boundary(target_hour: u8, now: (u16, u16, u16, u8, u8)) -> String {
    let (mut year, mut month, mut day, hour, _) = now;
    if hour >= target_hour {
        day += 1;
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = match month {
            2 => if leap { 29 } else { 28 },
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if day > days {
            day = 1;
            month += 1;
            if month > 12 {
                month = 1;
                year = year.saturating_add(1);
            }
        }
    }
    format!("{year:04}-{month:02}-{day:02}T{target_hour:02}:00:00")
}

pub fn update_task_xml(exe: &Path, start_boundary: &str) -> String {
    let working_directory = exe.parent().unwrap_or_else(|| Path::new(""));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><CalendarTrigger><StartBoundary>{}</StartBoundary><Enabled>true</Enabled><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger></Triggers>
  <Principals><Principal id="Owner"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT15M</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT5M</Interval><Count>2</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Owner"><Exec><Command>{}</Command><Arguments>auto-update</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>
</Task>"#,
        xml(start_boundary),
        xml(&exe.to_string_lossy()),
        xml(&working_directory.to_string_lossy())
    )
}

pub fn temporary_gui_task_xml(exe: &Path, sid: &str) -> String {
    let sid = xml(sid);
    let working_directory = exe.parent().unwrap_or_else(|| Path::new(""));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><TimeTrigger><StartBoundary>2099-01-01T00:00:00</StartBoundary><Enabled>false</Enabled></TimeTrigger></Triggers>
  <Principals><Principal id="Owner"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Owner"><Exec><Command>{}</Command><Arguments>gui</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>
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

    #[test]
    fn daily_boundary_rolls_to_next_day_month_and_year() {
        assert_eq!(next_daily_boundary(4, (2026, 12, 16, 3, 30)), "2026-12-16T04:00:00");
        assert_eq!(next_daily_boundary(4, (2026, 12, 16, 4, 0)), "2026-12-17T04:00:00");
        assert_eq!(next_daily_boundary(4, (2026, 12, 31, 5, 0)), "2027-01-01T04:00:00");
        assert_eq!(next_daily_boundary(4, (2028, 2, 28, 5, 0)), "2028-02-29T04:00:00");
    }

    #[test]
    fn update_task_runs_daily_as_system_and_gui_launcher_is_limited() {
        let xml = update_task_xml(Path::new(r"C:\Program Files\RAMDisk\runtime\ramdisk.exe"), "2026-12-17T04:00:00");
        assert!(xml.contains("<CalendarTrigger><StartBoundary>2026-12-17T04:00:00</StartBoundary>"));
        assert!(xml.contains("<DaysInterval>1</DaysInterval>"));
        assert!(xml.contains("<Arguments>auto-update</Arguments>"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        let launch = temporary_gui_task_xml(Path::new(r"C:\Program Files\RAMDisk\ramdisk.exe"), "S-1-5-21-1");
        assert!(launch.contains("<Arguments>gui</Arguments>"));
        assert!(launch.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(launch.contains("<UserId>S-1-5-21-1</UserId>"));
    }
}

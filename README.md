# RAMDisk 0.1.0

Experimental Windows CLI application written in Rust. No PowerShell scripts or third-party Rust dependencies. Uses Windows Task Scheduler, registry tools, Win32 APIs and the existing WinFsp-MemFs-Extended backend. This is not a new filesystem driver or a GUI.

This branch is a development preview. There is no published `ramdisk.exe` yet.
Mounting, crash recovery, and TEMP switching still need Windows integration
tests. Do not rely on this preview for important workloads.

Licensed under [AGPL-3.0-or-later](LICENSE).

## GitHub releases (planned)

The binary manager is [marcosnils/bin](https://github.com/marcosnils/bin).
Once a Windows `ramdisk.exe` is published as a GitHub release asset, the planned
commands are:

```powershell
bin install github.com/rozsazoltan/ramdisk
bin update ramdisk.exe
```

These commands have not been tested against a RAMDisk release. They target the
downloaded CLI, not an installed copy under `%ProgramFiles%\RAMDisk`.

## Requirements

- Windows 10/11 x64, WinFsp Core, trusted `memefs-x64.exe` from WinFsp-MemFs-Extended.
- Rust stable with the Windows MSVC toolchain and Visual Studio C++ Build Tools.
- Administrator access using the same account that will use TEMP.

## Build

```powershell
cargo build --release --locked
```

The executable is `target\release\ramdisk.exe`. Source only; no prebuilt executable is included.

## Migrate from the script version

Close every application using the RAM disk; unmounting destroys all its contents. From an elevated PowerShell using your own account, run:

```powershell
.\target\release\ramdisk.exe uninstall
```

This removes the old `RAMDisk` and `RAMDisk-Watchdog` tasks and restores the current user's SSD TEMP. If an old memefs process remains, stop that specific instance manually before installing. Do not remove an unrelated R: drive. Verify R: is absent and TEMP is restored.

## Install

```powershell
.\target\release\ramdisk.exe install
```

The default backend path is `D:\program\memefs\memefs-x64.exe`. To override it:

```powershell
.\target\release\ramdisk.exe install 'D:\other\memefs-x64.exe'
```

Installation copies the controller and existing backend into `%ProgramFiles%\RAMDisk`, restricts directory permissions, then registers and starts both tasks. The existing WinFsp Core installation is required; the backend must be the standalone memefs executable. Do not provide an untrusted executable. Existing install directories and tasks are rejected rather than overwritten.

The controller mounts global `R:` with an 8 GiB configured limit and creates `R:\Temp`. SYSTEM and Administrators retain full access. The selected user receives root read/traverse permission and full control of TEMP. This does not guarantee compatibility with all installers.

## Commands

```powershell
.\target\release\ramdisk.exe --version
.\target\release\ramdisk.exe status
.\target\release\ramdisk.exe start
.\target\release\ramdisk.exe stop
.\target\release\ramdisk.exe restore
.\target\release\ramdisk.exe uninstall
```

Install/start/stop/uninstall require elevation. `stop` unmounts and destroys RAM disk contents; the watchdog remains active to restore SSD TEMP and show a native Windows popup. `restore` is an emergency manual registry reset; stop the watchdog first or it may switch back to RAM. `uninstall` removes tasks and restores SSD TEMP; installed binaries remain for manual removal after processes exit. Reinstall requires manually removing the previous protected installation directory.

## Verification

Check the two scheduled tasks, `R:\Temp` write access and the stored user TEMP values:

```powershell
Get-ScheduledTask -TaskName 'RAMDisk*' | Select-Object TaskName, State
[Environment]::GetEnvironmentVariable('TEMP', 'User')
[Environment]::GetEnvironmentVariable('TMP', 'User')
Get-Content "$env:LOCALAPPDATA\RAMDisk\watchdog.log" -Tail 30
```

Test fallback only after closing RAM disk users. Stop the mount task, confirm SSD TEMP and popup, then start the mount task and check recovery. Test again after reboot. Test OpenCode separately with RAM and SSD TEMP; an NSIS filesystem compatibility problem may remain even with correct permissions.

## Known limitations

- Windows process environments are inherited snapshots. Registry changes and WM_SETTINGCHANGE cannot force existing applications to change TEMP. Sign out or restart affected apps.
- Boot/logon races and a forcibly stopped watchdog can leave a stale registry path. A full RAM disk or stalled filesystem triggers best-effort fallback; the probe has a timeout but Windows kernel I/O may still delay cleanup. Forced system shutdown cannot guarantee a registry reset. This is not a transparent filesystem-level fallback.
- Single interactive user, fixed drive R:, fixed 8 GiB, no tray GUI. The monitor uses a native message box rather than a notification-center toast.
- Job assignment may fail under restrictive Task Scheduler job policies; this fails the mount rather than leaving an unmanaged backend. A very short spawn/assign race remains.
- SYSTEM and watchdog task behavior, ACLs, WinFsp compatibility, and Task Scheduler XML need Windows runtime validation. No Windows binary is supplied.

## Upstream

- https://github.com/Ceiridge/WinFsp-MemFs-Extended
- https://github.com/winfsp/winfsp

The third-party backend is not redistributed in this repository; its own license applies.

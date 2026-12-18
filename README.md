# RAMDisk

![RAMDisk logo](assets/logo.svg)

> [!WARNING]
> RAMDisk is still in beta. Its version numbers use UTC CalVer: stable
> releases use `YYYY.M.PATCH` and prereleases use `YYYY.M.PATCH-rc.N`
> (consecutive prereleases increment `N` for the same patch). The version
> format only marks prerelease status; neither CalVer nor the absence of
> `-rc.N` means a release is stable or production-ready.

Experimental Windows application written in Rust with a lightweight egui
desktop interface and a CLI. It uses Windows Task Scheduler, Win32 APIs and the
existing WinFsp-MemFs-Extended backend. This is not a new filesystem driver.

Mounting, crash recovery, and TEMP switching still need live Windows integration
tests. Do not rely on this preview for important workloads.

Licensed under [AGPL-3.0-or-later](LICENSE).

## Windows installer and updates

The [Windows preview installer](installer/README.md) packages the desktop app
and CLI for all users and installs them into the fixed administrator-protected
`%ProgramFiles%\RAMDisk` folder. Its Start menu
shortcut opens the GUI. It does not install WinFsp, MemFs Extended, or the
background tasks. Selecting and installing dependency payloads inside setup is
planned. Dependency versions change only with a RAMDisk release. The WinFsp
driver requires administrator approval.

RAMDisk checks its GitHub releases on launch and reports an available update in
the app. Each app launch makes one update check and offers at most two manual
retry attempts, limiting unauthenticated GitHub API requests to three per launch.
A scheduled daily task also checks once per UTC day without launching the app and
stages a newer release for installation before the RAM disk service mounts on its
next start; automatic updates do not interrupt an active RAM disk.

The **Update now** action in the app confirms the update, locks the app behind a
progress dialog, prepares the verified release, safely stops tasks, installs the
new controller and protected runtime files, preserves existing tasks while
restarting them if they were running, and reopens the app. The active RAM disk is
stopped during this update; files stored only on the drive are lost. The previous
version files are backed up under `%ProgramData%\RAMDisk\update` so a failed
replacement can be rolled back.
Updates require future GitHub releases to publish `ramdisk-windows-x64.exe` and
its `.sha256` asset alongside the setup installer. The update executable and
installer are not code-signed; the release checksum verifies file integrity, not
publisher authenticity. The instructions below apply to source builds and manual
background task setup.

To prepare the original dependency installers for an offline machine, run this
on a machine with internet access:

```powershell
.\tools\stage-dependencies.ps1 -Destination "$env:TEMP\ramdisk-dependencies" -WinFsp -MemFs
```

Omit either switch if that dependency is not needed. The script downloads the
pinned WinFsp and MemFs Extended payloads, checks SHA-256, and
writes only to a new output directory. It does not execute installers or
modify the current Windows installation.

## Requirements

- Windows 10/11 x64, [WinFsp Core](https://github.com/winfsp/winfsp/releases)
  and a trusted `memefs-x64.exe` from the
  [WinFsp-MemFs-Extended installer](https://github.com/Ceiridge/WinFsp-MemFs-Extended/releases).
- Rust stable with the Windows MSVC toolchain and Visual Studio C++ Build Tools.
- Administrator access using the same account that will use TEMP.

After building, check the installed WinFsp files and a local MemFs backend
without running either one:

```powershell
.\target\release\ramdisk.exe dependencies
.\target\release\ramdisk.exe dependencies "$env:ProgramFiles\memefs\memefs-x64.exe"
```

The check reports both dependencies and returns a nonzero exit code if either
is missing or does not match the supported pins. This only checks files; it
does not validate driver health, perform a mount, or change the current
`install` command.

## Build

```powershell
cargo build --release --locked
```

The executable is `target\release\ramdisk.exe`.

## Desktop interface

Launch `ramdisk.exe` without arguments (or from the Start menu shortcut) to
open the GUI. The `gui` command does the same. The interface has four pages:

- **Overview** shows the mount state, Start/Stop controls, the Open folder
  shortcut and the configured fallback message.
- **Folders** lets you pick arbitrary folders to redirect onto the RAM disk
  while it is running. See [Folder redirection](#folder-redirection).
- **Settings** edits the drive letter, temp folder, RAM limit, autostart and
  extra fallback message, and can enable debug CSV statistics. Saving stops and recreates installed tasks in the
  stopped state and applies the settings after a UAC prompt.
- **Setup** checks the pinned WinFsp and MemFs dependencies and installs or
  removes the Windows tasks after UAC approval. If MemFs is missing, a warning
  tells you to select `memefs-x64.exe` from the menu beside MemFs. RAMDisk copies
  the verified executable, the verified WinFsp user-mode DLL, the controller and
  a manifest into the protected `runtime` folder inside the application folder.
  Stop the RAM disk before changing dependencies or repairing the runtime.
  The menus stay locked until the configured drive disappears.
  The WinFsp menu opens Windows
  Installer for the
  [pinned MSI](https://github.com/winfsp/winfsp/releases/download/v2.2/winfsp-2.2.26323.msi)
  you select locally. RAMDisk checks its SHA-256 first. Removing WinFsp
  affects other applications using the driver and removes the entire product.

Privileged RAMDisk actions run in the background while the window stays
responsive and shows a loading indicator; the protected application controller
is executed elevated. On failure, the helper displays the error in a Windows
dialog. Interrupted
installations are repaired from managed files when you press **Repair RAMDisk**;
unknown files are rejected rather than overwritten. The CLI remains available;
run `ramdisk.exe --help` to list its commands. Changing TEMP/TMP affects new
processes; restart apps that still use the old temp folder.

Windows shells may return before a GUI executable exits. In PowerShell scripts,
pipe CLI output through `Out-String` before reading `$LASTEXITCODE`, for example
`$version = (& .\ramdisk.exe --version | Out-String).Trim()`. For commands
without output, use `Start-Process -Wait -PassThru` and check `ExitCode`.

## Migrate from the script version

Close every application using the RAM disk; unmounting destroys all its contents. From an elevated PowerShell using your own account, run:

```powershell
.\target\release\ramdisk.exe uninstall
```

This removes the old `RAMDisk` and `RAMDisk-Watchdog` tasks. If the previous
version left `TEMP` or `TMP` pointing at `R:\Temp` without a saved original,
restore the affected user variables manually before installing. RAMDisk cannot
recover settings that an older version never saved. If an old memefs process
remains, stop that specific instance manually. Do not remove an unrelated R:
drive. Verify R: is absent and the user TEMP settings are correct.

## Install

```powershell
.\target\release\ramdisk.exe install
```

Without a path, `install` uses `%ProgramFiles%\memefs\memefs-x64.exe`, the
upstream installer default. Pass another path when the backend lives elsewhere:

```powershell
.\target\release\ramdisk.exe install "D:\tools\memefs\memefs-x64.exe"
```

Installation copies the controller, backend and the installed WinFsp `winfsp-x64.dll` (MemFs loads it from its own folder) into the protected `runtime` folder inside the application folder (`%ProgramFiles%\RAMDisk\runtime` for the default installer), protects the application and `%ProgramData%\RAMDisk` permissions, then registers and starts both tasks. The application folder must be on local NTFS with administrator-protected ancestors and no reparse points; unknown files are rejected. The existing WinFsp Core installation is required; the backend must be the standalone memefs executable verified by SHA-256, and the copied WinFsp DLL is verified by version and SHA-256. Interrupted installations can be repaired by running the same command or Setup again. Source builds outside an installed protected folder refuse privileged installation and elevation.

By default the controller mounts global `R:` with an 8 GiB configured limit and creates `R:\Temp` and `R:\Folders`. SYSTEM and Administrators retain full access. The selected user receives full control of the RAM disk root and inherited full control of every file and folder, so applications can write to `R:` like a normal disk. Other users do not receive access. This does not guarantee compatibility with all installers.

The elevated controller passes `-m \\.\R:` to MemFs for Windows Mount Manager registration.
This lets Node.js and Bun resolve native `realpath` calls. The controller checks TEMP path
resolution before signaling readiness. Existing drives pick up this change on the next mount.

## Session write estimates

Overview and a manual **Stop** report logical writes to the RAM volume in
decimal GB, not measured physical SSD savings. Rewrites count again. The
estimate includes internal activity such as heartbeat writes. WinFsp counters
are sampled every two seconds and published with the RAM-resident heartbeat.
The last few seconds of activity and multiple wraps of a single 32-bit
counter between samples can be missed. Unsupported counters show no estimate.

By default no statistics are written to SSD. With debug CSV enabled, a manual
Stop appends one row to `statistics.csv` beside the protected controller,
with UTC start and stop times, duration in seconds and estimated GB. An
unreadable heartbeat, crash, shutdown or task replacement may leave no row.

## Folder redirection

Open **Folders** to select detected cache folders or use **Add folder...**
for a custom path. RAMDisk looks for MBX targets and incremental data,
OpenCode's npm cache, npm-cache, uv, NVIDIA and DirectX shader caches.
It also detects Cache, Code Cache and GPUCache for OpenCode Desktop,
Messenger Next and VS Code, plus OpenCode Desktop ShaderCache,
Messenger Next GPUPersistentCache and VS Code CachedData.
Detection does not enable redirects. Selected profiles stay listed while
redirected; their sizes are measured in the RAM disk target. Sizes are estimates, not limits on future
writes. MBX builds can fill the RAM disk and may need to rebuild lost artifacts.
Keep MBX targets on disk if you need the resulting binaries after shutdown.

Browser caches are configured in **Browser cache setup** instead of redirecting
browser profile folders. For Firefox-based browsers (Firefox, Tor), open
`about:config` once and set `browser.cache.disk.enable = false`,
`browser.cache.memory.enable = true`, and
`browser.cache.memory.capacity = 262144`. Tor Browser normally defaults to a
memory-only cache with `browser.cache.memory.capacity = -1`; verify it there.
For Chromium-based browsers (Chrome, Brave, Edge, Helium, Chromium), the app can
write `DiskCacheDir` (`R:\Apps\<Browser>\Cache`, or the configured drive) and
`DiskCacheSize` (`268435456`, 256 MB) policies under
`HKCU\Software\Policies\<browser>`. It creates the cache folders when the RAM
disk is mounted and offers a reset that removes these two values to return to
browser defaults. Helium browser caches are no longer offered as folder
redirect profiles.

Close applications using the selected folders, then choose **Save & apply**.
When only the folder selection changes, the running watchdog applies it
without restarting the RAM disk. If the disk is stopped, start it first.
The watchdog retries busy folders and restores removed redirects before
applying new ones. Removing a redirect also deletes its RAM disk target after
files are unlocked, and reconciliation removes unreferenced target folders
under `R:\Folders`, reclaiming space that is no longer occupied. Saving the
selection does not mean every folder is ready.

Before mounting the RAM disk, the SYSTEM boot task marks every configured and
pending redirect folder in `pending_redirect_restore`, then turns each junction
back into an empty regular folder on disk. The pending list is cleared only
after all restores complete. If any restore fails (for example because a folder
is locked), mounting is aborted before the RAM drive is created, only failed
folders remain listed, and the failure is logged. This prevents an empty or
dangling RAM disk target from being exposed to applications that start during
Windows boot. On sign-out or clean shutdown, the user watchdog synchronously
restores redirects and the original TEMP/TMP values during session-end handling,
so the next boot starts with regular disk folders instead of stale junctions.
If shutdown is cancelled, the watchdog resets its state and reapplies the
redirects. Restore logs identify start, completion, and failure for each folder.
The user watchdog mirrors pending restore state through
`%LOCALAPPDATA%\RAMDisk\redirect-state.json`; the SYSTEM mount process validates
and syncs it into the protected config.

The watchdog replaces each selected folder with a directory junction into
`R:\Folders`. Applying a redirect permanently deletes the folder's existing
contents and does not create a backup. If the RAM disk stops, falls back, or
Windows shuts down, RAMDisk removes the junction and recreates an empty folder
on disk. Legacy `<folder>.ramdisk-backup-<hash>` folders from older versions are
deleted when their redirect is applied or restored. Files created while the
redirect was active live only on the RAM disk and are lost when it stops or the
machine restarts. Close applications using a folder before enabling or removing
it, and only redirect folders whose existing contents are safe to discard.

Redirects are user-level filesystem operations performed by the watchdog, not
by SYSTEM. System locations (Windows, Program Files, ProgramData, the RAMDisk
application folder), whole user profile/AppData/shell folders, the RAM disk
drive, reparse points and nested or duplicate folder selections are refused.
The configuration is stored in protected
`%ProgramData%\RAMDisk\config.json` as the `redirect_folders` string array.
Changes to other settings still stop the disk and recreate the tasks.
Save any volatile files you need before applying those changes.

## Settings

The drive letter, temp folder name, RAM size, autostart, optional extra
fallback message and redirected folders are stored in
`%ProgramData%\RAMDisk\config.json`. Defaults are `R:`, `Temp`, 8 GiB, autostart
enabled, an empty extra message and no redirected folders. Print the effective
settings with:

```powershell
.\target\release\ramdisk.exe config
```

Change settings from the GUI, or edit a copy of the printed JSON and apply it
from an elevated PowerShell using your own account:

```powershell
.\target\release\ramdisk.exe apply .\settings.json
```

Applying changes is fail-closed: if RAMDisk tasks exist, they are stopped,
redirected folders and the original `TEMP`/`TMP` values are restored using the
old settings, and the tasks are recreated without starting them. Start RAMDisk
afterwards. A drive letter already in use, the Windows system drive, unsafe
redirect locations and nested redirect folders are rejected. With autostart
disabled, manual `start` still works; boot and logon triggers are disabled.
The extra fallback message is appended to fallback notifications.

The user watchdog samples the mounted RAM disk capacity through its isolated probe
and shows native notifications once when usage first reaches 90% and 95%
(re-arming after usage drops below 85%). Warning and fallback notifications
include used/free capacity, system memory pressure, and the configured MBX
folder redirects when present. The watchdog does not write `watchdog.log`;
persistent writes are limited to necessary pending restore state. On a failed probe, the fallback
message includes the last capacity sample so you can distinguish a full RAM disk
from another filesystem stall. RAMDisk does not delete redirected caches
automatically; stop the RAM disk or close programs using it to discard contents.

## Commands

```powershell
.\target\release\ramdisk.exe --version
.\target\release\ramdisk.exe status
.\target\release\ramdisk.exe start
.\target\release\ramdisk.exe stop
.\target\release\ramdisk.exe restore
.\target\release\ramdisk.exe uninstall
```

Install/start/stop/uninstall require elevation. Use the same Windows account
for install and uninstall; the saved settings belong to that account.

The user watchdog shows a RAMDisk icon in the Windows notification area.
Hovering shows the current RAM disk usage and maximum capacity. Left-click
opens the GUI or focuses the existing window. Right-click for **Start** (or
**Repair** if tasks or runtime need repair), **Stop**, and **Open Window**.
Only left-click or Open Window launches the GUI.
RAMDisk allows one GUI window per interactive session: launching it again or
choosing Open Window restores and focuses the existing window instead of
opening another one. Stop asks for confirmation. The icon stays available
after Stop while the watchdog runs. If the watchdog itself is absent, open
RAMDisk from Start.

`stop` unmounts and destroys RAM disk contents. The watchdog remains active to
restore the previous user `TEMP` and `TMP` values and show a native popup.
The watchdog reads the settings from `%ProgramData%\RAMDisk\config.json` and
compares the saved original values against the configured RAM temp path.
RAMDisk restores the registry type and contents, or removes a value that was
originally absent. It leaves values alone if the user has since changed them.

Stop the watchdog before running `restore` manually. `uninstall` removes the
tasks and restores the saved settings. Protected runtime files remain for
manual removal after processes exit, and the Inno Setup uninstaller removes
only the installed controller and uninstaller. Remove the tasks in Setup before
uninstalling the application, then delete the `runtime` folder manually if it
is no longer needed. Reinstalling or repairing reuses the managed runtime.

## Verification

Check the two scheduled tasks, the configured temp folder write access and the stored user TEMP values:

```powershell
Get-ScheduledTask -TaskName 'RAMDisk*' | Select-Object TaskName, State
[Environment]::GetEnvironmentVariable('TEMP', 'User')
[Environment]::GetEnvironmentVariable('TMP', 'User')
Get-Content "$env:LOCALAPPDATA\RAMDisk\redirect-state.json" -ErrorAction SilentlyContinue
```

Verify fallback in a disposable Windows VM with no applications using the RAM
disk. Before installation, record both user values and their registry types:

```powershell
reg.exe query HKCU\Environment /v TEMP
reg.exe query HKCU\Environment /v TMP
```

1. Use distinct disk paths for `TEMP` and `TMP`, including one `REG_EXPAND_SZ`
   value. Confirm that the watchdog switches both to `R:\Temp` after mounting.
2. Stop the mount task. Check the fallback notification and verify that both
   original values and types return. Launch a new terminal from Explorer and
   check its inherited values. A terminal opened before fallback may keep its
   old values.
3. Restart the mount, confirm recovery, then stop the watchdog while RAM TEMP
   is active. Stop the mount and restart the watchdog. Verify that the original
   values return without rebooting.
4. Repeat with one value initially absent and verify that fallback and
   uninstall restore its absence. While RAM TEMP is active, change one user
   value to another disk path and verify that fallback leaves that edit alone.
   Test again after reboot.

Test OpenCode separately with RAM and disk-based TEMP. An NSIS compatibility
problem may remain even with correct permissions.

## Known limitations

- Windows process environments are inherited snapshots. Registry changes and WM_SETTINGCHANGE cannot force existing applications to change TEMP. Sign out or restart affected apps.
- During the first 60 seconds of Windows uptime, the watchdog defers one alert for a timeout after successful readback. Disk fallback is immediate. The next failed probe raises the alert; returning to RAM still requires two consecutive successful probes.
- Boot/logon races and a forcibly stopped watchdog can leave a stale registry path. A full RAM disk or stalled filesystem triggers best-effort fallback; the probe has a timeout but Windows kernel I/O may still delay cleanup. Forced system shutdown cannot guarantee a registry reset. This is not a transparent filesystem-level fallback.
- Single interactive user. The monitor uses a native message box rather than a notification-center toast.
- Folder redirection uses NTFS directory junctions and creates no backups. Applying a redirect deletes the existing folder contents permanently; stopping, removing, or restoring it recreates an empty folder. Files written while redirected are not copied back to disk. It has not been live-tested with browsers, build caches, locked folders, forced shutdowns, or fallback recovery yet; close programs using a folder if enabling or restoring fails.
- Folder restore failures leave TEMP/TMP on the SSD until the watchdog retries successfully. Pending restores are shown in the GUI and mirrored into `pending_redirect_restore`; fallback notifications include the concrete per-folder restore errors.
- A forced power loss or crash cannot run the session-end restore. The next boot task still restores before mounting the RAM disk, but a service that starts before that boot task can briefly observe the stale junction target until restore completes. Explicitly sign out or shut down cleanly when redirected applications auto-start very early.
- The pinned MemFs Extended v3.5 backend uses 64 KiB allocation units. Every non-empty file consumes at least one 64 KiB unit, so redirecting caches with many tiny files (for example MBX or npm caches) can use many times more RAM disk capacity than their logical folder sizes show. Keep tiny-file-heavy caches on the SSD when RAM capacity is limited.
- Job assignment may fail under restrictive Task Scheduler job policies; this fails the mount rather than leaving an unmanaged backend. A very short spawn/assign race remains.
- SYSTEM and watchdog task behavior, ACLs, WinFsp compatibility, and Task Scheduler XML need Windows runtime validation. No Windows binary is supplied.

## Upstream

- https://github.com/Ceiridge/WinFsp-MemFs-Extended
- https://github.com/winfsp/winfsp

The third-party backend is not redistributed in this repository; its own license applies.

# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- Show the count and combined size of selected cache profiles, including
  progress and partial estimates while folders are being measured.
- Add opt-in cache folder detection and background size estimates for MBX,
  OpenCode, npm, Helium and VS Code on the Folders page.
- Simple RAMDisk app logo in SVG, PNG and multi-size ICO formats, used in the
  desktop sidebar, window icon, installer/uninstaller and Start menu shortcut.
- Folder redirection: select arbitrary local folders in the new **Folders**
  page and redirect them onto the RAM disk with directory junctions while it is
  running. Existing contents move to a sibling backup and are restored on stop,
  fallback, settings changes and uninstall; files written while active remain
  on the RAM disk. The watchdog retries locked folders and reports failures.
- `redirect_folders` configuration with validation for duplicates, nesting and
  unsafe Windows locations, and mount creation of `R:\Folders`.
- Setup menus for native MemFs file selection and local WinFsp MSI installation
  or removal.
- Lightweight egui desktop interface launched by default when `ramdisk.exe` is
  started without arguments, with Overview, Settings and Setup pages that
  perform privileged actions through UAC-elevated CLI helpers.
- Configurable drive letter, temp folder name, RAM size, autostart and optional
  extra fallback message in `%ProgramData%\RAMDisk\config.json`, with `config`
  and privileged `apply <config.json>` CLI commands.

### Changed

- Store the controller, verified MemFs backend and manifest in the protected
  `runtime` folder inside the application folder instead of hardcoding
  `%ProgramFiles%\RAMDisk`, with manifest-checked repair of interrupted installs.
- Make the Windows installer elevated per-machine with a fixed
  administrator-protected `%ProgramFiles%\RAMDisk` folder and ACLs; the install
  location cannot be changed, and unsafe custom folders and unknown files are
  rejected instead of overwritten.
- Simplify Setup MemFs selection to a warning plus the `...` → `Browse...`
  menu, removing the editable path field and separate check button.
- `install` without a path now uses the managed runtime backend or
  `%ProgramFiles%\memefs\memefs-x64.exe` instead of a developer-specific location.
- Watchdog messaging and TEMP restoration follow the configured RAM temp path
  and append the optional fallback message.

### Fixed

- Report the failed health check in the watchdog log and fallback alert,
  distinguishing timeouts, heartbeat errors and individual file operations.
- Lock dependency changes while the configured drive is present, even when
  the RAM disk is not reporting a healthy heartbeat.
- Create redirect targets inside the existing RAM disk Folders directory
  without requesting permission to create directories at the drive root.
- Pass the drive-letter mount point (`R:`) to MemFs instead of `\\.\R:`, and
  grant the user access without changing the RAM folder owner (which failed
  with `icacls` error 1307 and aborted mounting after `R:\Temp` creation).
- Run GUI Start, Stop, Repair/Install, Uninstall, Save & apply and WinFsp
  actions in background threads with a loading indicator instead of freezing
  the window, and detect protected SYSTEM tasks from a standard user session.
- Copy the verified WinFsp user-mode DLL into the protected runtime folder so
  MemFs can load it and start instead of crashing with `0xc06d007e`.
- Validate the target drive and redirect folder paths before applying settings
  stops existing tasks, and restore redirected folders during elevated cleanup
  and manual `restore`.
- Protect elevated helpers against untrusted source executables and mismatched
  over-the-shoulder Windows accounts, and copy the backend from a locked handle
  verified by SHA-256 with a size limit.
- Resolve protected configuration paths with Windows known-folder APIs and
  protect `%ProgramData%\RAMDisk` and its config file.
- Avoid creating a console for GUI launches and enable Windows clipboard support.
- Show elevated helper errors, verify the backend before task creation and
  write Task Scheduler XML as UTF-16LE with a byte order mark.
- Validate the target drive before applying settings stops existing tasks.
- Preserve the original user `TEMP` and `TMP` registry values and restore them
  on fallback or watchdog recovery without overwriting later user edits.

## [0.1.0]

### Added

- Windows CLI for managing a dynamic 8 GiB RAM disk with memefs.
- Boot-time mount and interactive user watchdog tasks.
- User-scoped TEMP/TMP switching, heartbeat, timed filesystem probes, SSD fallback, and fallback notifications.
- Per-user TEMP permissions and protected installation directory.
- Status, start, stop, restore, and uninstall commands.

# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- Setup menus for native MemFs file selection and local WinFsp MSI installation
  or removal.
- Lightweight egui desktop interface launched by default when `ramdisk.exe` is
  started without arguments, with Overview, Settings and Setup pages that
  perform privileged actions through UAC-elevated CLI helpers.
- Configurable drive letter, temp folder name, RAM size, autostart and optional
  extra fallback message in `%ProgramData%\RAMDisk\config.json`, with `config`
  and privileged `apply <config.json>` CLI commands.

### Changed

- `install` without a path now uses `%ProgramFiles%\memefs\memefs-x64.exe`
  instead of a developer-specific location.
- Watchdog messaging and TEMP restoration follow the configured RAM temp path
  and append the optional fallback message.

### Fixed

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

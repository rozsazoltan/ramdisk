# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- Configurable drive letter, temp folder name, RAM size, autostart and optional
  extra fallback message in `%ProgramData%\RAMDisk\config.json`, with `config`
  and privileged `apply <config.json>` CLI commands.

### Changed

- `install` without a path now uses `%ProgramFiles%\memefs\memefs-x64.exe`
  instead of a developer-specific location.
- Watchdog messaging and TEMP restoration follow the configured RAM temp path
  and append the optional fallback message.

### Fixed

- Preserve the original user `TEMP` and `TMP` registry values and restore them
  on fallback or watchdog recovery without overwriting later user edits.

## [0.1.0]

### Added

- Windows CLI for managing a dynamic 8 GiB RAM disk with memefs.
- Boot-time mount and interactive user watchdog tasks.
- User-scoped TEMP/TMP switching, heartbeat, timed filesystem probes, SSD fallback, and fallback notifications.
- Per-user TEMP permissions and protected installation directory.
- Status, start, stop, restore, and uninstall commands.

# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Changed

- `install` without a path now uses `%ProgramFiles%\memefs\memefs-x64.exe`
  instead of a developer-specific location.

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

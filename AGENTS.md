# Project Guidelines

## Purpose

Build a lightweight, reliable Windows RAM disk manager in Rust. Reduce unnecessary SSD writes, improve temporary file I/O performance, and automatically clean up temporary files across system restarts.

Prioritize system stability, compatibility, security, and minimal resource consumption over performance gains.

## Core Requirements

- Use dynamic memory allocation with configurable capacity limits.
- Support automatic startup before user applications require temporary storage.
- Manage user-level `TEMP` and `TMP` variables without modifying system-level variables.
- Ensure compatibility with standard and elevated applications, installers, and development tools.
- Keep memory usage and background processing overhead minimal.

## Reliability and Fallback

The RAM disk is an optimization, not a system dependency. Windows and applications must remain functional when it is unavailable.

Automatically fall back to the original disk-based temporary directory when:

- RAM disk initialization fails.
- The underlying process crashes or stops.
- The filesystem becomes inaccessible or unresponsive.
- Available capacity becomes critically low.
- Permission or filesystem operations fail.

Notify the user when fallback occurs. Log the reason and restore RAM disk usage only after successful health checks. Avoid repeated notifications and uncontrolled restart loops.

Account for Windows process-level environment variable inheritance. Never assume that updating persistent environment variables also updates running applications.

## Security

Follow the principle of least privilege. Separate privileged operations from user-level monitoring and notifications.

Preserve appropriate filesystem ownership and permissions. Never grant unrestricted access merely to resolve compatibility issues.

Protect privileged executables and configuration files against unauthorized modification.

## Development Principles

Prefer native Rust and Windows APIs over external scripts and subprocesses. Keep dependencies minimal, responsibilities isolated, and error handling explicit.

Avoid silent failures, unnecessary complexity, destructive operations, and unreliable workarounds.

Preserve existing user settings and ensure clean, reversible installation and uninstallation.

Test startup failures, crashes, insufficient memory, full disks, permission errors, installer compatibility, shutdown, and recovery scenarios.

## Versioning

Use UTC CalVer (`YYYY.M.PATCH` for stable releases and `YYYY.M.PATCH-rc.N` for release candidates). Map prereleases to four numeric Windows file-version fields. Follow Conventional Commits and Keep a Changelog.

Do not consider the application production-ready until fallback behavior, security boundaries, and Windows compatibility have been validated.
